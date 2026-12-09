use std::{
    collections::HashMap,
    net::{Ipv4Addr, Ipv6Addr, TcpListener},
    path::{Path, PathBuf},
    process::Stdio,
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Arc, Mutex, OnceLock,
    },
    time::Duration,
};

use futures::{SinkExt, StreamExt};
use serde_json::{json, Value};
use tokio::{
    process::{Child, Command},
    sync::{mpsc, oneshot},
};
use tokio_tungstenite::{connect_async, tungstenite::Message as WsMsg};

/// Bounded outbound queue depth for the CDP WebSocket writer task.
const CDP_WRITE_QUEUE_CAP: usize = 256;
/// Hard ceiling for a Chrome `/json/version` response body.
const MAX_CDP_VERSION_BYTES: usize = 64 * 1024;

/// Parsed CDP event delivered from the browser WebSocket reader loop.
#[derive(Debug, Clone)]
pub struct CdpEvent {
    pub session_id: Option<String>,
    pub method: String,
    pub params: Value,
}

/// Low-level multiplexed CDP JSON-RPC client over a single browser WebSocket.
#[derive(Clone)]
pub struct CdpClient {
    tx: mpsc::Sender<String>,
    pending: Arc<Mutex<HashMap<u64, oneshot::Sender<Result<Value, String>>>>>,
    next_id: Arc<AtomicU64>,
    alive: Arc<AtomicBool>,
    reader_abort: Arc<Mutex<Option<tokio::task::AbortHandle>>>,
    writer_abort: Arc<Mutex<Option<tokio::task::AbortHandle>>>,
}

/// Removes every in-flight waiter and fails it with `reason` so no caller keeps
/// waiting for a response that can never arrive.
fn drain_pending(
    pending: &Mutex<HashMap<u64, oneshot::Sender<Result<Value, String>>>>,
    reason: &str,
) {
    let waiters: Vec<oneshot::Sender<Result<Value, String>>> = {
        let mut map = pending.lock().unwrap_or_else(|e| e.into_inner());
        map.drain().map(|(_, tx)| tx).collect()
    };
    for tx in waiters {
        let _ = tx.send(Err(reason.to_owned()));
    }
}

/// RAII guard that guarantees a `pending` slot is released on every exit path
/// (response, timeout, send failure, or caller cancelling the future).
struct PendingGuard<'a> {
    pending: &'a Mutex<HashMap<u64, oneshot::Sender<Result<Value, String>>>>,
    id: u64,
}

impl Drop for PendingGuard<'_> {
    fn drop(&mut self) {
        self.pending
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&self.id);
    }
}

impl CdpClient {
    /// Connects to a Chrome DevTools Protocol browser WebSocket URL and spawns reader/writer tasks.
    pub async fn connect(
        ws_url: &str,
        event_tx: mpsc::UnboundedSender<CdpEvent>,
        on_disconnect: Arc<dyn Fn() + Send + Sync>,
    ) -> Result<Self, String> {
        validate_cdp_ws_url(ws_url)?;

        let (ws_stream, _) = tokio::time::timeout(Duration::from_secs(8), connect_async(ws_url))
            .await
            .map_err(|_| format!("connect CDP WebSocket timed out: {ws_url}"))?
            .map_err(|e| format!("connect CDP WebSocket failed ({ws_url}): {e}"))?;

        let (mut write_half, mut read_half) = ws_stream.split();
        let (tx, mut rx) = mpsc::channel::<String>(CDP_WRITE_QUEUE_CAP);
        let pending: Arc<Mutex<HashMap<u64, oneshot::Sender<Result<Value, String>>>>> =
            Arc::new(Mutex::new(HashMap::new()));
        let alive = Arc::new(AtomicBool::new(true));
        let reader_abort: Arc<Mutex<Option<tokio::task::AbortHandle>>> = Arc::new(Mutex::new(None));
        let writer_abort: Arc<Mutex<Option<tokio::task::AbortHandle>>> = Arc::new(Mutex::new(None));
        let disconnect_once = Arc::new(AtomicBool::new(false));

        let writer_alive = alive.clone();
        let writer_pending = pending.clone();
        let writer_reader_abort = reader_abort.clone();
        let writer_handle = tokio::spawn(async move {
            while let Some(text) = rx.recv().await {
                if write_half.send(WsMsg::Text(text.into())).await.is_err() {
                    writer_alive.store(false, Ordering::SeqCst);
                    drain_pending(&writer_pending, "CDP connection closed");
                    if let Some(abort) = writer_reader_abort
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .take()
                    {
                        abort.abort();
                    }
                    break;
                }
            }
            let _ = write_half.close().await;
            writer_alive.store(false, Ordering::SeqCst);
            drain_pending(&writer_pending, "CDP connection closed");
        });

        let reader_pending = pending.clone();
        let reader_alive = alive.clone();
        let reader_writer_abort = writer_abort.clone();
        let reader_disconnect_once = disconnect_once.clone();
        let reader_handle = tokio::spawn(async move {
            while let Some(msg) = read_half.next().await {
                match msg {
                    Ok(WsMsg::Text(text)) => {
                        let Ok(val) = serde_json::from_str::<Value>(text.as_str()) else {
                            continue;
                        };
                        if let Some(id) = val.get("id").and_then(Value::as_u64) {
                            let resp = if let Some(err) = val.get("error") {
                                let msg = err
                                    .get("message")
                                    .and_then(Value::as_str)
                                    .unwrap_or("CDP command error")
                                    .to_owned();
                                Err(msg)
                            } else {
                                Ok(val.get("result").cloned().unwrap_or_else(|| json!({})))
                            };
                            if let Some(waiter) = reader_pending
                                .lock()
                                .unwrap_or_else(|e| e.into_inner())
                                .remove(&id)
                            {
                                let _ = waiter.send(resp);
                            }
                        } else if let Some(method) = val.get("method").and_then(Value::as_str) {
                            let session_id = val
                                .get("sessionId")
                                .and_then(Value::as_str)
                                .map(ToOwned::to_owned);
                            let params = val.get("params").cloned().unwrap_or_else(|| json!({}));
                            let _ = event_tx.send(CdpEvent {
                                session_id,
                                method: method.to_owned(),
                                params,
                            });
                        }
                    }
                    Ok(WsMsg::Ping(_)) | Ok(WsMsg::Pong(_)) | Ok(WsMsg::Binary(_)) => {}
                    Ok(WsMsg::Close(_)) | Err(_) => break,
                    Ok(_) => {}
                }
            }
            reader_alive.store(false, Ordering::SeqCst);
            if let Some(abort) = reader_writer_abort
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .take()
            {
                abort.abort();
            }
            drain_pending(&reader_pending, "CDP connection closed");
            if !reader_disconnect_once.swap(true, Ordering::SeqCst) {
                on_disconnect();
            }
        });

        *reader_abort.lock().unwrap_or_else(|e| e.into_inner()) =
            Some(reader_handle.abort_handle());
        *writer_abort.lock().unwrap_or_else(|e| e.into_inner()) =
            Some(writer_handle.abort_handle());
        if !alive.load(Ordering::SeqCst) {
            // A task already exited before its abort handle was installed; finish the cleanup
            // here so no half-open connection survives.
            if let Some(abort) = reader_abort
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .take()
            {
                abort.abort();
            }
            if let Some(abort) = writer_abort
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .take()
            {
                abort.abort();
            }
            drain_pending(&pending, "CDP connection closed");
        }

        Ok(Self {
            tx,
            pending,
            next_id: Arc::new(AtomicU64::new(1)),
            alive,
            reader_abort,
            writer_abort,
        })
    }

    pub fn is_alive(&self) -> bool {
        self.alive.load(Ordering::SeqCst)
    }

    pub fn close(&self) {
        self.alive.store(false, Ordering::SeqCst);
        if let Some(abort) = self
            .reader_abort
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
        {
            abort.abort();
        }
        if let Some(abort) = self
            .writer_abort
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
        {
            abort.abort();
        }
        drain_pending(&self.pending, "CDP connection closed");
    }

    /// Fire-and-forget CDP command (ideal for `Page.screencastFrameAck` and high-frequency mouse moves).
    pub fn send_fire_and_forget(
        &self,
        session_id: Option<&str>,
        method: &str,
        params: Value,
    ) -> Result<(), String> {
        if !self.is_alive() {
            return Err("CDP connection is not active".to_owned());
        }
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let mut payload = json!({
            "id": id,
            "method": method,
            "params": params,
        });
        if let Some(sid) = session_id {
            payload["sessionId"] = json!(sid);
        }
        let encoded = serde_json::to_string(&payload).map_err(|e| e.to_string())?;
        match self.tx.try_send(encoded) {
            Ok(()) => Ok(()),
            Err(mpsc::error::TrySendError::Full(_)) => Err("CDP writer queue full".to_owned()),
            Err(mpsc::error::TrySendError::Closed(_)) => {
                Err("CDP writer channel closed".to_owned())
            }
        }
    }

    /// Sends a CDP command and awaits its JSON response with timeout.
    pub async fn send_cmd(
        &self,
        session_id: Option<&str>,
        method: &str,
        params: Value,
    ) -> Result<Value, String> {
        self.send_cmd_timeout(session_id, method, params, Duration::from_secs(15))
            .await
    }

    pub async fn send_cmd_timeout(
        &self,
        session_id: Option<&str>,
        method: &str,
        params: Value,
        timeout: Duration,
    ) -> Result<Value, String> {
        if !self.is_alive() {
            return Err("CDP connection is not active".to_owned());
        }
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (resp_tx, resp_rx) = oneshot::channel();
        self.pending
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(id, resp_tx);
        let _pending_guard = PendingGuard {
            pending: &self.pending,
            id,
        };

        let mut payload = json!({
            "id": id,
            "method": method,
            "params": params,
        });
        if let Some(sid) = session_id {
            payload["sessionId"] = json!(sid);
        }
        let encoded = serde_json::to_string(&payload).map_err(|e| e.to_string())?;

        match tokio::time::timeout(timeout, self.tx.send(encoded)).await {
            Ok(Ok(())) => {}
            Ok(Err(_)) => return Err("CDP writer channel closed".to_owned()),
            Err(_) => return Err(format!("CDP command timed out: {method}")),
        }

        match tokio::time::timeout(timeout, resp_rx).await {
            Ok(Ok(res)) => res,
            Ok(Err(_)) => Err(format!("CDP response dropped for {method}")),
            Err(_) => Err(format!("CDP command timed out: {method}")),
        }
    }
}

/// Rendering backend selection for managed headless Chromium.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BrowserGpuMode {
    Vulkan,
    GlEgl,
    Cpu,
}

impl BrowserGpuMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Vulkan => "vulkan",
            Self::GlEgl => "gl_egl",
            Self::Cpu => "cpu",
        }
    }

    pub fn chromium_args(self) -> &'static [&'static str] {
        match self {
            Self::Vulkan => &[
                "--use-gl=angle",
                "--use-angle=vulkan",
                "--enable-features=Vulkan",
                "--ignore-gpu-blocklist",
                "--enable-gpu-rasterization",
            ],
            Self::GlEgl => &[
                "--use-gl=angle",
                "--use-angle=gl-egl",
                "--ozone-platform=headless",
                "--ignore-gpu-blocklist",
                "--enable-gpu-rasterization",
            ],
            Self::Cpu => &["--disable-gpu"],
        }
    }
}

/// Resolves headless Chromium GPU mode from optional env value and DRM render-node availability.
pub fn resolve_browser_gpu_mode(raw: Option<&str>, has_drm_render_node: bool) -> BrowserGpuMode {
    match raw.map(str::trim).unwrap_or("").to_ascii_lowercase().as_str() {
        "0" | "false" | "off" | "no" | "cpu" | "none" | "disable" | "disabled" => {
            BrowserGpuMode::Cpu
        }
        "egl" | "gl" | "gl-egl" | "gl_egl" | "opengl" => BrowserGpuMode::GlEgl,
        "1" | "true" | "on" | "yes" | "gpu" | "vulkan" | "vk" => BrowserGpuMode::Vulkan,
        _ => {
            if has_drm_render_node {
                BrowserGpuMode::Vulkan
            } else {
                BrowserGpuMode::Cpu
            }
        }
    }
}

fn has_accessible_drm_render_node() -> bool {
    #[cfg(target_os = "linux")]
    {
        let Ok(entries) = std::fs::read_dir("/dev/dri") else {
            return false;
        };
        for entry in entries.flatten() {
            let name = entry.file_name();
            if !name.to_string_lossy().starts_with("renderD") {
                continue;
            }
            if std::fs::OpenOptions::new()
                .read(true)
                .write(true)
                .open(entry.path())
                .is_ok()
            {
                return true;
            }
        }
        false
    }
    #[cfg(not(target_os = "linux"))]
    {
        false
    }
}

fn resolve_browser_gpu_mode_from_env() -> BrowserGpuMode {
    resolve_browser_gpu_mode(
        std::env::var("ASTMORA_BROWSER_GPU").ok().as_deref(),
        has_accessible_drm_render_node(),
    )
}

/// Server-managed headless Chromium child process.
pub struct ManagedChrome {
    pub child: Child,
    pub port: u16,
    pub cdp_http_url: String,
    pub ws_url: String,
    pub gpu_mode: BrowserGpuMode,
}

impl ManagedChrome {
    /// Finds a Chromium / Chrome binary on the host.
    pub fn find_binary() -> Option<PathBuf> {
        if let Ok(env_bin) = std::env::var("ASTMORA_BROWSER_BIN") {
            let p = PathBuf::from(env_bin.trim());
            if p.is_file() {
                return Some(p);
            }
        }
        const CANDIDATES: &[&str] = &[
            "/usr/bin/chromium",
            "/usr/lib/chromium/chromium",
            "/usr/bin/google-chrome-stable",
            "/opt/google/chrome/chrome",
            "/usr/bin/chromium-browser",
            "/usr/bin/google-chrome",
        ];
        for path in CANDIDATES {
            let p = Path::new(path);
            if p.is_file() {
                return Some(p.to_path_buf());
            }
        }
        None
    }

    pub async fn launch(profile_dir: &Path) -> Result<Self, String> {
        let bin = Self::find_binary().ok_or_else(|| {
            "未检测到本机 Chromium/Chrome（可安装 chromium 或设置 ASTMORA_BROWSER_BIN）".to_owned()
        })?;

        let preferred = resolve_browser_gpu_mode_from_env();
        match Self::launch_with_mode(&bin, profile_dir, preferred).await {
            Ok(chrome) => Ok(chrome),
            Err(err) if preferred != BrowserGpuMode::Cpu => {
                tracing::warn!(
                    gpu_mode = preferred.as_str(),
                    error = %err,
                    "managed Chromium GPU launch failed; falling back to CPU (--disable-gpu)"
                );
                Self::launch_with_mode(&bin, profile_dir, BrowserGpuMode::Cpu).await
            }
            Err(err) => Err(err),
        }
    }

    async fn launch_with_mode(
        bin: &Path,
        profile_dir: &Path,
        gpu_mode: BrowserGpuMode,
    ) -> Result<Self, String> {
        std::fs::create_dir_all(profile_dir)
            .map_err(|e| format!("failed to create browser profile dir: {e}"))?;

        // Clean stale singleton locks left by a previously crashed headless browser.
        for lock_name in ["SingletonLock", "SingletonSocket", "SingletonCookie"] {
            let lock_path = profile_dir.join(lock_name);
            let _ = std::fs::remove_file(&lock_path);
        }

        let port = pick_free_local_port()?;
        let mut cmd = Command::new(bin);
        cmd.arg("--headless=new")
            .arg("--remote-debugging-address=127.0.0.1")
            .arg(format!("--remote-debugging-port={port}"))
            .arg(format!("--user-data-dir={}", profile_dir.display()))
            .arg("--no-first-run")
            .arg("--no-default-browser-check")
            .args(gpu_mode.chromium_args())
            .arg("--disable-dev-shm-usage")
            .arg("--disable-background-networking")
            .arg("--disable-sync")
            .arg("--metrics-recording-only")
            .arg("--mute-audio")
            .arg("--disable-blink-features=AutomationControlled")
            // Enables crisp native HiDPI (up to 4x) output in Page.startScreencast on Linux headless
            // for desktop Retina and high-density mobile displays.
            .arg("--force-device-scale-factor=4")
            .arg("--window-size=1280,800")
            .arg("--lang=zh-CN")
            .arg("--accept-lang=zh-CN,zh;q=0.9,en;q=0.8")
            .arg("--no-sandbox")
            .arg("about:blank")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(true);

        let mut child = cmd
            .spawn()
            .map_err(|e| format!("failed to launch Chromium ({}): {e}", bin.display()))?;

        let cdp_http_url = format!("http://127.0.0.1:{port}");
        let ws_url =
            match wait_for_cdp_ws_url(&cdp_http_url, &mut child, Duration::from_secs(10)).await {
                Ok(url) => url,
                Err(err) => {
                    let _ = child.kill().await;
                    let _ = child.wait().await;
                    return Err(err);
                }
            };

        tracing::info!(
            bin = %bin.display(),
            port,
            gpu_mode = gpu_mode.as_str(),
            ws_url = %ws_url,
            "managed headless Chromium started"
        );

        Ok(Self {
            child,
            port,
            cdp_http_url,
            ws_url,
            gpu_mode,
        })
    }

    pub async fn stop(mut self) {
        let _ = self.child.kill().await;
        let _ = self.child.wait().await;
    }
}

fn pick_free_local_port() -> Result<u16, String> {
    let listener = TcpListener::bind("127.0.0.1:0")
        .map_err(|e| format!("failed to allocate local debug port: {e}"))?;
    let port = listener
        .local_addr()
        .map_err(|e| format!("failed to inspect local debug port: {e}"))?
        .port();
    Ok(port)
}

/// Shared singleton HTTP client for CDP discovery: no redirect following (kills 3xx SSRF),
/// short connect/read timeouts, and a reused connection pool.
fn cdp_http_client() -> &'static reqwest::Client {
    static CLIENT: OnceLock<reqwest::Client> = OnceLock::new();
    CLIENT.get_or_init(|| {
        reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(3))
            .timeout(Duration::from_secs(5))
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .unwrap_or_else(|_| reqwest::Client::new())
    })
}

fn has_forbidden_url_chars(raw: &str) -> bool {
    raw.is_empty()
        || raw
            .chars()
            .any(|c| (c as u32) < 0x20 || c == '\u{7f}' || c.is_whitespace())
}

fn reject_v4(ip: Ipv4Addr) -> Result<(), String> {
    if ip.is_unspecified() || ip.is_link_local() || ip.is_broadcast() || ip.is_multicast() {
        return Err(format!("CDP URL 禁止访问非公网 IPv4 地址 {ip}"));
    }
    Ok(())
}

fn reject_v6(ip: Ipv6Addr) -> Result<(), String> {
    if ip.is_unspecified() || ip.is_multicast() {
        return Err(format!("CDP URL 禁止访问非公网 IPv6 地址 {ip}"));
    }
    if (ip.segments()[0] & 0xffc0) == 0xfe80 {
        return Err(format!("CDP URL 禁止访问 IPv6 链路本地地址 {ip}"));
    }
    if let Some(v4) = ip.to_ipv4_mapped() {
        reject_v4(v4)?;
    }
    Ok(())
}

/// Blocks cloud metadata endpoints and non-routable special ranges while keeping
/// loopback (`127.0.0.1` / `::1` / `localhost`) and private LAN addresses usable.
fn validate_cdp_host(url: &reqwest::Url) -> Result<(), String> {
    let host = url
        .host_str()
        .ok_or_else(|| "CDP URL 缺少主机名".to_owned())?;
    let lowered = host.trim_end_matches('.').to_ascii_lowercase();
    if lowered == "metadata.google.internal" || lowered == "metadata.goog" {
        return Err("CDP URL 禁止访问云元数据端点".to_owned());
    }
    let bare = host.trim_start_matches('[').trim_end_matches(']');
    if let Ok(ip4) = bare.parse::<Ipv4Addr>() {
        reject_v4(ip4)?;
    } else if let Ok(ip6) = bare.parse::<Ipv6Addr>() {
        reject_v6(ip6)?;
    }
    Ok(())
}

fn validate_cdp_http_url(raw: &str) -> Result<reqwest::Url, String> {
    if has_forbidden_url_chars(raw) {
        return Err("CDP URL 为空或含非法控制字符/空白".to_owned());
    }
    let url = reqwest::Url::parse(raw).map_err(|e| format!("无效的 CDP URL ({raw}): {e}"))?;
    if url.scheme() != "http" && url.scheme() != "https" {
        return Err(format!(
            "CDP URL 仅支持 http/https 协议（当前: {}）",
            url.scheme()
        ));
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err("CDP URL 禁止内嵌用户名/密码".to_owned());
    }
    if url.query().is_some() {
        return Err("CDP URL 禁止携带 query 参数".to_owned());
    }
    if url.fragment().is_some() {
        return Err("CDP URL 禁止携带 fragment".to_owned());
    }
    validate_cdp_host(&url)?;
    Ok(url)
}

fn validate_cdp_ws_url(raw: &str) -> Result<reqwest::Url, String> {
    if has_forbidden_url_chars(raw) {
        return Err("CDP WebSocket URL 为空或含非法控制字符/空白".to_owned());
    }
    let url =
        reqwest::Url::parse(raw).map_err(|e| format!("无效的 CDP WebSocket URL ({raw}): {e}"))?;
    if url.scheme() != "ws" && url.scheme() != "wss" {
        return Err(format!(
            "CDP WebSocket URL 仅支持 ws/wss 协议（当前: {}）",
            url.scheme()
        ));
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err("CDP WebSocket URL 禁止内嵌用户名/密码".to_owned());
    }
    if url.fragment().is_some() {
        return Err("CDP WebSocket URL 禁止携带 fragment".to_owned());
    }
    validate_cdp_host(&url)?;
    Ok(url)
}

fn is_loopback_host(host: &str) -> bool {
    let bare = host
        .trim_start_matches('[')
        .trim_end_matches(']')
        .trim_end_matches('.')
        .to_ascii_lowercase();
    if bare == "localhost" {
        return true;
    }
    if let Ok(ip4) = bare.parse::<Ipv4Addr>() {
        return ip4.is_loopback();
    }
    if let Ok(ip6) = bare.parse::<Ipv6Addr>() {
        return ip6.is_loopback();
    }
    false
}

/// Accepts the `webSocketDebuggerUrl` only when it points at the same host as the
/// probed HTTP endpoint, or when both sides are loopback (`localhost` ⇄ `127.0.0.1`).
fn ws_host_matches_http(http: &reqwest::Url, ws: &reqwest::Url) -> bool {
    let (Some(h), Some(w)) = (http.host_str(), ws.host_str()) else {
        return false;
    };
    if h.eq_ignore_ascii_case(w) {
        return true;
    }
    is_loopback_host(h) && is_loopback_host(w)
}

/// Streams a JSON body with a hard byte ceiling so a hostile/huge `/json/version`
/// response can never be buffered without bound.
async fn read_bounded_json(resp: reqwest::Response, max_bytes: usize) -> Result<Value, String> {
    if resp.content_length().is_some_and(|n| n > max_bytes as u64) {
        return Err("Chrome /json/version 响应体积超过 64 KB 安全上限".to_owned());
    }
    let mut buf: Vec<u8> = Vec::new();
    let mut stream = resp.bytes_stream();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|e| format!("读取 Chrome /json/version 响应失败: {e}"))?;
        if buf.len().saturating_add(chunk.len()) > max_bytes {
            return Err("Chrome /json/version 响应体积超过 64 KB 安全上限".to_owned());
        }
        buf.extend_from_slice(&chunk);
    }
    serde_json::from_slice(&buf).map_err(|e| format!("解析 Chrome /json/version 失败: {e}"))
}

async fn wait_for_cdp_ws_url(
    cdp_http_url: &str,
    child: &mut Child,
    timeout: Duration,
) -> Result<String, String> {
    let deadline = tokio::time::Instant::now() + timeout;
    let version_url = format!("{}/json/version", cdp_http_url.trim_end_matches('/'));

    loop {
        if let Ok(Some(status)) = child.try_wait() {
            return Err(format!("Chromium exited prematurely with status {status}"));
        }
        if let Ok(resp) = cdp_http_client().get(&version_url).send().await {
            if resp.status().is_success() {
                if let Ok(body) = read_bounded_json(resp, MAX_CDP_VERSION_BYTES).await {
                    if let Some(ws) = body
                        .get("webSocketDebuggerUrl")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                    {
                        if let Ok(url) = validate_cdp_ws_url(ws) {
                            return Ok(url.to_string());
                        }
                    }
                }
            }
        }
        if tokio::time::Instant::now() >= deadline {
            return Err(format!(
                "Chromium CDP endpoint did not become ready at {version_url}"
            ));
        }
        tokio::time::sleep(Duration::from_millis(120)).await;
    }
}

/// Resolves an external CDP HTTP or WS URL to its browser `webSocketDebuggerUrl`.
pub async fn resolve_cdp_ws_url(raw: &str) -> Result<(String, String), String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("empty CDP URL".to_owned());
    }
    if has_forbidden_url_chars(trimmed) {
        return Err("CDP URL 含非法控制字符或空白".to_owned());
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower.starts_with("ws://") || lower.starts_with("wss://") {
        let normalized = validate_cdp_ws_url(trimmed)?.to_string();
        return Ok((normalized.clone(), normalized));
    }
    let http_parsed = if lower.starts_with("http://") || lower.starts_with("https://") {
        validate_cdp_http_url(trimmed)?
    } else if lower.contains("://") {
        return Err(format!("不支持的 CDP URL 协议: {trimmed}"));
    } else {
        validate_cdp_http_url(&format!("http://{trimmed}"))?
    };
    let http_url = http_parsed.to_string().trim_end_matches('/').to_owned();
    let version_url = format!("{http_url}/json/version");
    let resp = cdp_http_client()
        .get(&version_url)
        .send()
        .await
        .map_err(|e| format!("无法连接外部 Chrome CDP ({version_url}): {e}"))?;
    if !resp.status().is_success() {
        return Err(format!(
            "外部 Chrome CDP 返回 HTTP {} ({version_url})",
            resp.status()
        ));
    }
    let body = read_bounded_json(resp, MAX_CDP_VERSION_BYTES).await?;
    let ws = body
        .get("webSocketDebuggerUrl")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "Chrome /json/version 缺少 webSocketDebuggerUrl".to_owned())?;
    let ws_url = validate_cdp_ws_url(ws)?;
    if !ws_host_matches_http(&http_parsed, &ws_url) {
        return Err(format!(
            "Chrome /json/version 返回的 webSocketDebuggerUrl 主机与请求主机不一致: {ws}"
        ));
    }
    Ok((http_url, ws_url.to_string()))
}

/// Key descriptor mapped from frontend key strings (`enter`, `Control+a`, `up`, etc.) to CDP `Input.dispatchKeyEvent`.
pub struct MappedKey {
    pub key: String,
    pub code: String,
    pub windows_vk: u32,
    pub modifiers: u32,
    pub text: Option<String>,
    pub commands: Vec<&'static str>,
}

pub fn map_key_combo(raw: &str) -> MappedKey {
    let parts: Vec<&str> = raw.split('+').filter(|s| !s.is_empty()).collect();
    let mut modifiers: u32 = 0;
    let mut main_key = raw.trim();

    if parts.len() > 1 {
        for &p in &parts[..parts.len() - 1] {
            match p.to_ascii_lowercase().as_str() {
                "alt" => modifiers |= 1,
                "control" | "ctrl" => modifiers |= 2,
                "meta" | "cmd" | "command" => modifiers |= 4,
                "shift" => modifiers |= 8,
                _ => {}
            }
        }
        main_key = parts[parts.len() - 1];
    }

    let lower = main_key.to_ascii_lowercase();
    let (key, code, vk, text) = match lower.as_str() {
        "enter" | "return" => ("Enter".into(), "Enter".into(), 13, Some("\r".into())),
        "escape" | "esc" => ("Escape".into(), "Escape".into(), 27, None),
        "tab" => ("Tab".into(), "Tab".into(), 9, None),
        "backspace" => ("Backspace".into(), "Backspace".into(), 8, None),
        "delete" | "del" => ("Delete".into(), "Delete".into(), 46, None),
        "page_up" | "pageup" => ("PageUp".into(), "PageUp".into(), 33, None),
        "page_down" | "pagedown" => ("PageDown".into(), "PageDown".into(), 34, None),
        "home" => ("Home".into(), "Home".into(), 36, None),
        "end" => ("End".into(), "End".into(), 35, None),
        "up" | "arrowup" => ("ArrowUp".into(), "ArrowUp".into(), 38, None),
        "down" | "arrowdown" => ("ArrowDown".into(), "ArrowDown".into(), 40, None),
        "left" | "arrowleft" => ("ArrowLeft".into(), "ArrowLeft".into(), 37, None),
        "right" | "arrowright" => ("ArrowRight".into(), "ArrowRight".into(), 39, None),
        "space" | " " => (" ".into(), "Space".into(), 32, Some(" ".into())),
        other => {
            if let Some(ch) = other.chars().next().filter(|_| other.chars().count() == 1) {
                let upper = ch.to_ascii_uppercase();
                let vk = upper as u32;
                let code = if ch.is_ascii_alphabetic() {
                    format!("Key{upper}")
                } else if ch.is_ascii_digit() {
                    format!("Digit{ch}")
                } else {
                    String::new()
                };
                let key_str = if (modifiers & 8) != 0 {
                    upper.to_string()
                } else {
                    main_key.to_owned()
                };
                (key_str, code, vk, None)
            } else {
                (main_key.to_owned(), main_key.to_owned(), 0, None)
            }
        }
    };

    let mut commands = Vec::new();
    let ctrl_or_meta = (modifiers & (2 | 4)) != 0;
    if ctrl_or_meta {
        match lower.as_str() {
            "a" => commands.push("selectAll"),
            "c" => commands.push("copy"),
            "x" => commands.push("cut"),
            "z" if (modifiers & 8) != 0 => commands.push("redo"),
            "z" => commands.push("undo"),
            "y" => commands.push("redo"),
            _ => {}
        }
    }

    MappedKey {
        key,
        code,
        windows_vk: vk,
        modifiers,
        text,
        commands,
    }
}

/// Splits an agent-supplied selector into `(base_css, Some(text))` when it ends with a
/// Playwright-style text pseudo-class `:has-text("...")` / `:has-text('...')` / `:text("...")` /
/// `:text('...')`, otherwise `(selector, None)`. The base CSS is what
/// `document.querySelectorAll` can safely digest; the extracted text is applied afterwards as a
/// substring filter, preferring the innermost visible element.
pub fn split_text_pseudo_selector(selector: &str) -> (String, Option<String>) {
    let s = selector.trim();
    for pseudo in [":has-text(", ":text("] {
        let Some(open) = s.rfind(pseudo) else {
            continue;
        };
        let after_open = open + pseudo.len();
        let Some(rest) = s.get(after_open..) else {
            continue;
        };
        // Byte-accurate split: quoted literal (up to the matching UNESCAPED quote, honoring
        // backslash escapes `\\"` / `\\'`) or bare literal (up to the first `)`), then require
        // a closing `)` after the literal.
        let (text, tail_start) = match rest.chars().next() {
            Some(q @ ('"' | '\'')) => {
                let after_q = q.len_utf8();
                let mut unescaped = String::new();
                let mut closing = None;
                let mut escaped = false;
                for (i, c) in rest[after_q..].char_indices() {
                    if escaped {
                        unescaped.push(c);
                        escaped = false;
                        continue;
                    }
                    match c {
                        '\\' => escaped = true,
                        _ if c == q => {
                            closing = Some(after_q + i);
                            break;
                        }
                        _ => unescaped.push(c),
                    }
                }
                let Some(end) = closing else {
                    // Unterminated quoted literal: treat as a raw (non-pseudo) selector.
                    continue;
                };
                (unescaped, end + q.len_utf8())
            }
            _ => match rest.find(')') {
                Some(end) => (rest[..end].to_owned(), end),
                None => continue,
            },
        };
        if !rest[tail_start..].trim_start().starts_with(')') {
            continue;
        }
        let base = s[..open].trim();
        // An empty base selector (e.g. `:text("Login")`) means "scan all elements".
        let base = if base.is_empty() {
            "*".to_owned()
        } else {
            base.to_owned()
        };
        let text = text.trim().to_owned();
        if text.is_empty() {
            continue;
        }
        return (base, Some(text));
    }
    (s.to_owned(), None)
}

/// JS source of the same splitter, embedded into evaluate_js snippets so the browser and Rust
/// sides share one selector contract.
pub fn split_text_pseudo_selector_js() -> &'static str {
    r#"function __splitTextPseudo(sel) {
  const s = String(sel || '').trim();
  for (const pseudo of [':has-text(', ':text(']) {
    const open = s.lastIndexOf(pseudo);
    if (open === -1) continue;
    let rest = s.slice(open + pseudo.length);
    let text = null;
    if (rest.startsWith('"') || rest.startsWith("'")) {
      const q = rest[0];
      let end = -1, unescaped = '';
      for (let i = 1; i < rest.length; i++) {
        const c = rest[i];
        if (c === '\\' && i + 1 < rest.length) { unescaped += rest[i + 1]; i++; continue; }
        if (c === q) { end = i; break; }
        unescaped += c;
      }
      if (end === -1) continue;
      text = unescaped;
      rest = rest.slice(end + 1);
    } else {
      const end = rest.indexOf(')');
      if (end === -1) continue;
      text = rest.slice(0, end);
      rest = rest.slice(end);
    }
    if (!rest.trim().startsWith(')')) continue;
    let base = s.slice(0, open).trim();
    if (!base) base = '*';
    if (!text || !text.trim()) continue;
    return [base, text.trim()];
  }
  return [s, null];
}"#
}

/// Builds a self-contained JS snippet that inspects the DOM element at `(x, y)` or by CSS `selector`.
pub fn inspect_element_js(x: Option<f64>, y: Option<f64>, selector: Option<&str>) -> String {
    let sel_json = serde_json::to_string(&selector.unwrap_or("")).unwrap_or_else(|_| "\"\"".into());
    let x_val = x.filter(|v| v.is_finite()).unwrap_or(-1.0);
    let y_val = y.filter(|v| v.is_finite()).unwrap_or(-1.0);
    let splitter = split_text_pseudo_selector_js();
    format!(
        r#"(() => {{
  const selArg = {sel_json};
  let el = null;
  let offsetX = 0, offsetY = 0;
  if (selArg) {{
    {splitter}
    const [base_sel, has_text] = __splitTextPseudo(selArg);
    try {{
      let all = Array.from(document.querySelectorAll(base_sel));
      if (has_text !== null) {{
        // Filter to nodes whose OWN text matches, then keep only the innermost ones: a node
        // that CONTAINS another matching node is an outer wrapper (html/body/div#root) and is
        // dropped. This precisely targets `button:has-text("Astmora")` at the button itself
        // (decorative child spans containing the text are preferred when visible) and lets
        // container selectors (`div:has-text(...)` / `:text(...)`) shed body/html so the
        // click lands on the real innermost target, never the viewport center.
        const matched = all.filter(n => n.textContent && n.textContent.includes(has_text));
        const visible = matched.filter(n => {{ const r = n.getBoundingClientRect(); return r.width > 0 && r.height > 0; }});
        const innermostVisible = visible.filter(n => !visible.some(other => other !== n && n.contains(other)));
        const innermostAny = matched.filter(n => !matched.some(other => other !== n && n.contains(other)));
        all = innermostVisible.length ? innermostVisible : (innermostAny.length ? innermostAny : matched);
      }}
      el = all.find(n => {{ const b = n.getBoundingClientRect(); return b.width > 0 && b.height > 0; }}) || all[0] || null;
    }} catch (_) {{}}
  }} else {{
    let doc = document;
    let cx = {x_val}, cy = {y_val};
    for (let depth = 0; depth < 6; depth++) {{
      const hit = doc.elementFromPoint(cx, cy);
      if (!hit) break;
      el = hit;
      if (hit.shadowRoot && typeof hit.shadowRoot.elementFromPoint === 'function') {{
        const inner = hit.shadowRoot.elementFromPoint(cx, cy);
        if (inner && inner !== hit) {{ el = inner; continue; }}
      }}
      if (hit.tagName === 'IFRAME') {{
        try {{
          const idoc = hit.contentDocument;
          if (!idoc) break;
          const r = hit.getBoundingClientRect();
          offsetX += r.left; offsetY += r.top;
          cx -= r.left; cy -= r.top;
          doc = idoc;
          continue;
        }} catch (_) {{ break; }}
      }}
      break;
    }}
  }}
  if (!el) return null;

  const esc = (s) => {{
    try {{ return CSS.escape(s); }} catch (_) {{ return String(s).replace(/([^a-zA-Z0-9_-])/g, '\\$1'); }}
  }};
  const buildSelector = (node) => {{
    if (!node || node.nodeType !== 1) return '';
    if (node.id) {{
      const byId = '#' + esc(node.id);
      try {{ if (node.ownerDocument.querySelectorAll(byId).length === 1) return byId; }} catch (_) {{}}
    }}
    const testId = node.getAttribute('data-testid') || node.getAttribute('data-test') || node.getAttribute('name');
    if (testId) {{
      const attr = node.hasAttribute('data-testid') ? 'data-testid' : (node.hasAttribute('data-test') ? 'data-test' : 'name');
      const byAttr = node.tagName.toLowerCase() + '[' + attr + '="' + testId.replace(/"/g, '\\"') + '"]';
      try {{ if (node.ownerDocument.querySelectorAll(byAttr).length === 1) return byAttr; }} catch (_) {{}}
    }}
    const parts = [];
    let cur = node;
    let steps = 0;
    while (cur && cur.nodeType === 1 && steps < 4) {{
      let seg = cur.tagName.toLowerCase();
      if (cur.id) {{
        seg = '#' + esc(cur.id);
        parts.unshift(seg);
        break;
      }}
      const cls = Array.from(cur.classList || []).filter(c => c && c.length < 36 && !/^\d/.test(c)).slice(0, 2);
      if (cls.length) seg += '.' + cls.map(esc).join('.');
      const parent = cur.parentElement;
      if (parent) {{
        const same = Array.from(parent.children).filter(c => c.tagName === cur.tagName);
        if (same.length > 1) {{
          seg += ':nth-of-type(' + (same.indexOf(cur) + 1) + ')';
        }}
      }}
      parts.unshift(seg);
      try {{
        const full = parts.join(' > ');
        if (node.ownerDocument.querySelectorAll(full).length === 1) return full;
      }} catch (_) {{}}
      cur = parent;
      steps++;
    }}
    return parts.join(' > ');
  }};

  const rect = el.getBoundingClientRect();
  const cs = (el.ownerDocument.defaultView || window).getComputedStyle(el);
  const px = (v) => Math.round(parseFloat(v) || 0);
  const parentEl = el.parentElement && !['HTML', 'BODY'].includes(el.tagName) ? el.parentElement : null;
  const textRaw = (el.innerText || el.textContent || el.value || el.getAttribute('aria-label') || el.getAttribute('placeholder') || el.getAttribute('alt') || '').trim().replace(/\s+/g, ' ');
  return {{
    tag: el.tagName.toLowerCase(),
    id: el.id || '',
    classes: Array.from(el.classList || []).slice(0, 12),
    role: el.getAttribute('role') || '',
    ariaLabel: el.getAttribute('aria-label') || '',
    selector: buildSelector(el),
    parentSelector: parentEl ? buildSelector(parentEl) : '',
    text: textRaw.slice(0, 200),
    outerHtml: (el.outerHTML || '').slice(0, 600),
    rect: {{
      x: Math.round(rect.left + offsetX),
      y: Math.round(rect.top + offsetY),
      width: Math.round(rect.width),
      height: Math.round(rect.height),
    }},
    boxModel: {{
      pt: px(cs.paddingTop), pr: px(cs.paddingRight), pb: px(cs.paddingBottom), pl: px(cs.paddingLeft),
      mt: px(cs.marginTop), mr: px(cs.marginRight), mb: px(cs.marginBottom), ml: px(cs.marginLeft),
    }},
    styles: {{
      color: cs.color,
      backgroundColor: cs.backgroundColor,
      fontSize: cs.fontSize,
      fontWeight: cs.fontWeight,
      display: cs.display,
      position: cs.position,
      padding: cs.padding,
      margin: cs.margin,
      borderRadius: cs.borderRadius,
    }},
    url: location.href,
    title: document.title || '',
  }};
}})()"#
    )
}

/// Builds a concise accessible DOM snapshot for Agent page reading & interaction.
pub fn page_snapshot_js() -> &'static str {
    r#"(() => {
  const esc = (s) => {
    try { return CSS.escape(s); } catch (_) { return String(s).replace(/([^a-zA-Z0-9_-])/g, '\\$1'); }
  };
  const sel = (el) => {
    if (el.id) return '#' + esc(el.id);
    const name = el.getAttribute('name');
    if (name) return el.tagName.toLowerCase() + '[name="' + name.replace(/"/g, '\\"') + '"]';
    const cls = Array.from(el.classList || []).filter(c => c && c.length < 32).slice(0, 2);
    let s = el.tagName.toLowerCase() + (cls.length ? '.' + cls.map(esc).join('.') : '');
    const p = el.parentElement;
    if (p) {
      const same = Array.from(p.children).filter(c => c.tagName === el.tagName);
      if (same.length > 1) s += ':nth-of-type(' + (same.indexOf(el) + 1) + ')';
    }
    return s;
  };
  const nodes = Array.from(document.querySelectorAll('a[href], button, input, textarea, select, [role="button"], [role="link"], [onclick]'));
  const interactive = [];
  for (const el of nodes) {
    if (interactive.length >= 60) break;
    const r = el.getBoundingClientRect();
    if (r.width < 4 || r.height < 4) continue;
    if (r.bottom < 0 || r.top > window.innerHeight + 600) continue;
    const text = (el.innerText || el.value || el.getAttribute('aria-label') || el.getAttribute('placeholder') || el.getAttribute('title') || '').trim().replace(/\s+/g, ' ').slice(0, 80);
    if (!text && !['INPUT', 'TEXTAREA', 'SELECT'].includes(el.tagName)) continue;
    interactive.push({
      tag: el.tagName.toLowerCase(),
      type: el.getAttribute('type') || undefined,
      text,
      href: el.getAttribute('href') || undefined,
      selector: sel(el),
      x: Math.round(r.left + r.width / 2),
      y: Math.round(r.top + r.height / 2),
      w: Math.round(r.width),
      h: Math.round(r.height),
    });
  }
  const textExcerpt = (document.body ? document.body.innerText : '').trim().replace(/\s+/g, ' ').slice(0, 2000);
  return {
    url: location.href,
    title: document.title || '',
    scrollY: Math.round(window.scrollY),
    innerWidth: window.innerWidth,
    innerHeight: window.innerHeight,
    interactive,
    textExcerpt,
  };
})()"#
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{body::Body, routing::get, Json, Router};
    use std::sync::atomic::AtomicUsize;
    use tokio::net::TcpListener as TokioListener;

    async fn serve_http(router: Router) -> u16 {
        let listener = TokioListener::bind("127.0.0.1:0").await.expect("bind");
        let port = listener.local_addr().expect("addr").port();
        tokio::spawn(async move {
            let _ = axum::serve(listener, router).await;
        });
        port
    }

    fn version_router(ws_url: String) -> Router {
        Router::new().route(
            "/json/version",
            get(move || {
                let ws = ws_url.clone();
                async move { Json(json!({ "webSocketDebuggerUrl": ws })) }
            }),
        )
    }

    #[test]
    fn validate_http_url_rejects_unsafe_and_allows_local() {
        for bad in [
            "",
            "http://127.0.0.1:9222\n/json",
            "http://127.0.0.1:9222 /json",
            "http://user:pw@127.0.0.1:9222",
            "http://127.0.0.1:9222?x=1",
            "http://127.0.0.1:9222#frag",
            "file:///etc/passwd",
            "javascript:alert(1)",
            "http://169.254.169.254",
            "http://[::ffff:169.254.169.254]",
            "http://0.0.0.0:9222",
            "http://[fe80::1]:9222",
            "http://metadata.google.internal",
            "http://METADATA.GOOGLE.INTERNAL.",
        ] {
            assert!(
                validate_cdp_http_url(bad).is_err(),
                "must reject http url: {bad:?}"
            );
        }
        for ok in [
            "http://127.0.0.1:9222",
            "http://[::1]:9222",
            "http://localhost:9222",
            "http://192.168.1.10:9222",
            "https://10.0.0.5:9222",
        ] {
            assert!(
                validate_cdp_http_url(ok).is_ok(),
                "must allow http url: {ok:?}"
            );
        }
    }

    #[test]
    fn validate_ws_url_rejects_unsafe_and_allows_local() {
        for bad in [
            "",
            "ws://127.0.0.1:9222\u{0}/x",
            "ws://127.0.0.1:9222 /x",
            "ws://user:pw@127.0.0.1:9222/devtools",
            "ws://127.0.0.1:9222/devtools#frag",
            "http://127.0.0.1:9222",
            "ws://169.254.169.254/devtools",
            "ws://[::ffff:0.0.0.0]/devtools",
            "ws://[fe80::1]/devtools",
            "ws://metadata.goog/devtools",
        ] {
            assert!(
                validate_cdp_ws_url(bad).is_err(),
                "must reject ws url: {bad:?}"
            );
        }
        for ok in [
            "ws://127.0.0.1:9222/devtools/browser/1",
            "wss://localhost:9222/devtools/browser/1",
            "ws://[::1]:9222/devtools",
            "ws://192.168.1.10:9222/devtools",
            "ws://127.0.0.1:9222/devtools?token=1",
        ] {
            assert!(validate_cdp_ws_url(ok).is_ok(), "must allow ws url: {ok:?}");
        }
    }

    #[test]
    fn ws_host_matching_allows_loopback_alias_only() {
        let http = reqwest::Url::parse("http://localhost:9222").unwrap();
        let ws = reqwest::Url::parse("ws://127.0.0.1:9222/devtools/browser/test").unwrap();
        assert!(ws_host_matches_http(&http, &ws));

        let evil = reqwest::Url::parse("ws://evil.example.com/devtools").unwrap();
        assert!(!ws_host_matches_http(&http, &evil));
        let metadata = reqwest::Url::parse("ws://169.254.169.254/devtools").unwrap();
        assert!(!ws_host_matches_http(&http, &metadata));

        assert!(is_loopback_host("localhost"));
        assert!(is_loopback_host("[::1]"));
        assert!(is_loopback_host("127.5.5.5"));
        assert!(!is_loopback_host("192.168.1.10"));
    }

    #[tokio::test]
    async fn resolve_rejects_redirect_without_following() {
        let hits = Arc::new(AtomicUsize::new(0));
        let redirect_hits = hits.clone();
        let router = Router::new()
            .route(
                "/json/version",
                get(|| async { axum::response::Redirect::temporary("/hijack") }),
            )
            .route(
                "/hijack",
                get(move || {
                    let counter = redirect_hits.clone();
                    async move {
                        counter.fetch_add(1, Ordering::SeqCst);
                        Json(json!({ "webSocketDebuggerUrl": "ws://127.0.0.1:1/devtools" }))
                    }
                }),
            );
        let port = serve_http(router).await;

        let err = resolve_cdp_ws_url(&format!("http://127.0.0.1:{port}"))
            .await
            .expect_err("redirect must not be followed");
        assert!(err.contains("307"), "unexpected error: {err}");
        assert_eq!(hits.load(Ordering::SeqCst), 0, "redirect target was hit");
    }

    #[tokio::test]
    async fn resolve_aborts_oversized_streamed_version_response() {
        let router = Router::new().route(
            "/json/version",
            get(|| async {
                let chunk = "a".repeat(8 * 1024);
                let stream =
                    futures::stream::iter((0..32).map(move |_| {
                        Ok::<_, std::io::Error>(axum::body::Bytes::from(chunk.clone()))
                    }));
                Body::from_stream(stream)
            }),
        );
        let port = serve_http(router).await;

        let err = resolve_cdp_ws_url(&format!("http://127.0.0.1:{port}"))
            .await
            .expect_err("oversized body must be rejected");
        assert!(err.contains("64 KB"), "unexpected error: {err}");
    }

    #[tokio::test]
    async fn resolve_rejects_declared_oversized_version_response() {
        let router = Router::new().route(
            "/json/version",
            get(|| async { Body::from(vec![b'a'; MAX_CDP_VERSION_BYTES + 4096]) }),
        );
        let port = serve_http(router).await;

        let err = resolve_cdp_ws_url(&format!("http://127.0.0.1:{port}"))
            .await
            .expect_err("oversized body must be rejected");
        assert!(err.contains("64 KB"), "unexpected error: {err}");
    }

    #[tokio::test]
    async fn resolve_rejects_cross_host_and_metadata_ws_urls() {
        for ws in [
            "ws://169.254.169.254/devtools",
            "ws://evil.example.com/devtools",
            "ws://metadata.google.internal/devtools",
        ] {
            let port = serve_http(version_router(ws.to_owned())).await;
            let err = resolve_cdp_ws_url(&format!("http://127.0.0.1:{port}"))
                .await
                .expect_err("cross-host ws url must be rejected");
            assert!(
                err.contains("webSocketDebuggerUrl") || err.contains("禁止"),
                "unexpected error for {ws}: {err}"
            );
        }
    }

    #[tokio::test]
    async fn resolve_accepts_loopback_alias_and_scheme_less_input() {
        let ws_cell: Arc<OnceLock<String>> = Arc::new(OnceLock::new());
        let handler_cell = ws_cell.clone();
        let router = Router::new().route(
            "/json/version",
            get(move || {
                let cell = handler_cell.clone();
                async move {
                    let ws = cell.get().cloned().unwrap_or_default();
                    Json(json!({ "webSocketDebuggerUrl": ws }))
                }
            }),
        );
        let port = serve_http(router).await;
        let ws = format!("ws://localhost:{port}/devtools/browser/test");
        let _ = ws_cell.set(ws.clone());

        let (http_url, ws_url) = resolve_cdp_ws_url(&format!("127.0.0.1:{port}"))
            .await
            .expect("scheme-less loopback url must resolve");
        assert_eq!(http_url, format!("http://127.0.0.1:{port}"));
        assert_eq!(ws_url, ws);
    }

    #[tokio::test]
    async fn resolve_passes_through_valid_ws_url() {
        let (http_url, ws_url) = resolve_cdp_ws_url("ws://127.0.0.1:9222/devtools/browser/1")
            .await
            .expect("valid ws url must pass through");
        assert_eq!(ws_url, "ws://127.0.0.1:9222/devtools/browser/1");
        assert_eq!(http_url, ws_url);
    }

    #[tokio::test]
    async fn resolve_rejects_unsupported_schemes() {
        for bad in [
            "file:///etc/passwd",
            "ftp://127.0.0.1:9222",
            "javascript:alert(1)",
            "data:text/html,<b>1</b>",
        ] {
            assert!(
                resolve_cdp_ws_url(bad).await.is_err(),
                "must reject {bad:?}"
            );
        }
    }

    /// Real WebSocket server that answers every JSON-RPC request and pushes one event.
    async fn spawn_ws_responder() -> u16 {
        let listener = TokioListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            let Ok((stream, _)) = listener.accept().await else {
                return;
            };
            let Ok(mut ws) = tokio_tungstenite::accept_async(stream).await else {
                return;
            };
            let event = json!({
                "method": "Target.targetCreated",
                "sessionId": "s1",
                "params": { "targetInfo": { "targetId": "t1" } },
            });
            let _ = ws.send(WsMsg::Text(event.to_string().into())).await;
            while let Some(Ok(msg)) = ws.next().await {
                match msg {
                    WsMsg::Text(text) => {
                        let Ok(val) = serde_json::from_str::<Value>(text.as_str()) else {
                            continue;
                        };
                        let Some(id) = val.get("id").and_then(Value::as_u64) else {
                            continue;
                        };
                        let reply = json!({ "id": id, "result": { "ok": true } });
                        let _ = ws.send(WsMsg::Text(reply.to_string().into())).await;
                    }
                    WsMsg::Close(_) => break,
                    _ => {}
                }
            }
        });
        port
    }

    /// Real WebSocket server that completes the handshake but never answers.
    async fn spawn_ws_silent() -> u16 {
        let listener = TokioListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            if let Ok((stream, _)) = listener.accept().await {
                if let Ok(_ws) = tokio_tungstenite::accept_async(stream).await {
                    // Hold the socket open without ever answering a command.
                    futures::future::pending::<()>().await;
                }
            }
        });
        port
    }

    #[tokio::test]
    async fn cdp_client_roundtrip_delivers_response_and_events() {
        let port = spawn_ws_responder().await;
        let (event_tx, mut event_rx) = mpsc::unbounded_channel();
        let client = CdpClient::connect(
            &format!("ws://127.0.0.1:{port}/devtools/browser/1"),
            event_tx,
            Arc::new(|| {}),
        )
        .await
        .expect("connect");

        let result = client
            .send_cmd(None, "Target.getTargets", json!({}))
            .await
            .expect("response");
        assert_eq!(result["ok"], json!(true));

        let event = tokio::time::timeout(Duration::from_secs(2), event_rx.recv())
            .await
            .expect("event must arrive")
            .expect("event channel open");
        assert_eq!(event.method, "Target.targetCreated");
        assert_eq!(event.session_id.as_deref(), Some("s1"));
        assert!(client.is_alive());

        client.close();
        assert!(!client.is_alive());
    }

    #[tokio::test]
    async fn close_wakes_pending_waiter_immediately() {
        let port = spawn_ws_silent().await;
        let (event_tx, _event_rx) = mpsc::unbounded_channel();
        let client = CdpClient::connect(
            &format!("ws://127.0.0.1:{port}/devtools/browser/1"),
            event_tx,
            Arc::new(|| {}),
        )
        .await
        .expect("connect");

        let waiter = client.clone();
        let started = std::time::Instant::now();
        let task = tokio::spawn(async move {
            waiter
                .send_cmd_timeout(None, "Page.enable", json!({}), Duration::from_secs(15))
                .await
        });
        tokio::time::sleep(Duration::from_millis(150)).await;
        assert_eq!(
            client
                .pending
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .len(),
            1
        );

        client.close();

        let outcome = tokio::time::timeout(Duration::from_secs(1), task)
            .await
            .expect("waiter must be woken within 1s")
            .expect("task joined");
        assert_eq!(outcome.unwrap_err(), "CDP connection closed");
        assert!(started.elapsed() < Duration::from_secs(2));
        assert!(!client.is_alive());
        assert_eq!(
            client
                .pending
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .len(),
            0
        );
    }

    #[tokio::test]
    async fn cancelled_send_cmd_timeout_releases_pending_slot() {
        let port = spawn_ws_silent().await;
        let (event_tx, _event_rx) = mpsc::unbounded_channel();
        let client = CdpClient::connect(
            &format!("ws://127.0.0.1:{port}/devtools/browser/1"),
            event_tx,
            Arc::new(|| {}),
        )
        .await
        .expect("connect");

        {
            let fut =
                client.send_cmd_timeout(None, "Page.enable", json!({}), Duration::from_secs(15));
            tokio::pin!(fut);
            let _ = tokio::time::timeout(Duration::from_millis(150), &mut fut).await;
            assert_eq!(
                client
                    .pending
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .len(),
                1,
                "slot must be registered while the command is in flight"
            );
        }

        assert_eq!(
            client
                .pending
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .len(),
            0,
            "dropping the future must release the pending slot"
        );
        client.close();
    }

    #[tokio::test]
    async fn connect_rejects_unsafe_ws_urls() {
        let (event_tx, _event_rx) = mpsc::unbounded_channel::<CdpEvent>();
        for bad in [
            "ws://169.254.169.254/devtools",
            "http://127.0.0.1:9222",
            "ws://metadata.google.internal/devtools",
        ] {
            let outcome = CdpClient::connect(bad, event_tx.clone(), Arc::new(|| {})).await;
            let err = outcome
                .err()
                .unwrap_or_else(|| panic!("unsafe ws url must be rejected: {bad}"));
            assert!(!err.is_empty(), "error must be descriptive for {bad}");
        }
    }

    #[test]
    fn send_fire_and_forget_applies_bounded_backpressure() {
        let (tx, rx) = mpsc::channel::<String>(CDP_WRITE_QUEUE_CAP);
        let client = CdpClient {
            tx,
            pending: Arc::new(Mutex::new(HashMap::new())),
            next_id: Arc::new(AtomicU64::new(1)),
            alive: Arc::new(AtomicBool::new(true)),
            reader_abort: Arc::new(Mutex::new(None)),
            writer_abort: Arc::new(Mutex::new(None)),
        };

        for _ in 0..CDP_WRITE_QUEUE_CAP {
            client.tx.try_send("x".to_owned()).expect("queue has room");
        }
        assert_eq!(
            client
                .send_fire_and_forget(None, "Page.enable", json!({}))
                .unwrap_err(),
            "CDP writer queue full"
        );

        drop(rx);
        assert_eq!(
            client
                .send_fire_and_forget(None, "Page.enable", json!({}))
                .unwrap_err(),
            "CDP writer channel closed"
        );
    }

    #[test]
    fn inspect_element_js_sanitizes_non_finite_coordinates() {
        for (x, y) in [
            (Some(f64::NAN), Some(f64::NAN)),
            (Some(f64::INFINITY), Some(f64::NEG_INFINITY)),
            (None, Some(f64::INFINITY)),
        ] {
            let js = inspect_element_js(x, y, None);
            let line = js
                .lines()
                .find(|l| l.contains("let cx ="))
                .expect("coordinate line");
            assert!(line.contains("-1"), "unexpected line: {line}");
            assert!(!line.contains("inf"), "non-finite leaked: {line}");
            assert!(!js.contains("NaN"), "NaN leaked into JS");
        }

        let js = inspect_element_js(Some(12.0), Some(34.0), None);
        assert!(js.contains("let cx = 12, cy = 34;"));
    }

    #[test]
    fn split_text_pseudo_selector_recognizes_playwright_pseudo_classes() {
        // Double-quoted :has-text
        let (base, text) =
            split_text_pseudo_selector(r#"button[role="menuitem"]:has-text("Astmora")"#);
        assert_eq!(base, r#"button[role="menuitem"]"#);
        assert_eq!(text.as_deref(), Some("Astmora"));

        // Single-quoted :has-text
        let (base, text) = split_text_pseudo_selector("a:has-text('登录')");
        assert_eq!(base, "a");
        assert_eq!(text.as_deref(), Some("登录"));

        // :text(...)
        let (base, text) = split_text_pseudo_selector(r#"div.card >> :text("Continue")"#);
        assert_eq!(base, "div.card >>");
        assert_eq!(text.as_deref(), Some("Continue"));

        // Empty base becomes "*"
        let (base, text) = split_text_pseudo_selector(":text(\"Login\")");
        assert_eq!(base, "*");
        assert_eq!(text.as_deref(), Some("Login"));

        // Plain selectors pass through untouched
        for plain in [
            "#submit-btn",
            "input[name='q']",
            "button[role=\"menuitem\"]",
            "div > span.klass",
        ] {
            let (base, text) = split_text_pseudo_selector(plain);
            assert_eq!(base, plain);
            assert!(
                text.is_none(),
                "plain selector {plain:?} must not extract text"
            );
        }

        // Text containing `)` or braces stays intact (quoted form)
        let (base, text) = split_text_pseudo_selector(r#"button:has-text("Next (page 2)")"#);
        assert_eq!(base, "button");
        assert_eq!(text.as_deref(), Some("Next (page 2)"));

        // Unterminated pseudo-class falls back to the raw selector (native error contract)
        let (base, text) = split_text_pseudo_selector("button:has-text(\"oops");
        assert_eq!(base, "button:has-text(\"oops");
        assert!(text.is_none());

        // Whitespace around the selector is trimmed
        let (base, text) = split_text_pseudo_selector("  a:has-text('去设置')  ");
        assert_eq!(base, "a");
        assert_eq!(text.as_deref(), Some("去设置"));

        // Escaped quotes inside the text literal: `\"` / `\'` are unescaped to `"` / `'`.
        let (base, text) = split_text_pseudo_selector(r#"a:has-text("He said \"hi\"")"#);
        assert_eq!(base, "a");
        assert_eq!(text.as_deref(), Some("He said \"hi\""));

        let (base, text) = split_text_pseudo_selector(r#"button:text('It\'s here')"#);
        assert_eq!(base, "button");
        assert_eq!(text.as_deref(), Some("It's here"));

        // An escaped backslash itself survives as a single backslash.
        let (base, text) = split_text_pseudo_selector(r#"span:has-text("C:\\path\\to")"#);
        assert_eq!(base, "span");
        let expected_backslash = "C:\\path\\to".to_owned().replace("\\\\", "\\");
        assert_eq!(text.as_deref(), Some(expected_backslash.as_str()));
    }

    #[test]
    fn inspect_element_js_embeds_text_pseudo_splitter() {
        let js = inspect_element_js(None, None, Some(r#"button:has-text("Astmora")"#));
        assert!(
            js.contains("__splitTextPseudo"),
            "splitter must be embedded"
        );
        assert!(
            js.contains(
                r#"__splitTextPseudo("button:has-text(\"Astmora\")")"#
                    .replace("\\\"", "\"")
                    .as_str()
            ) || js.contains("button:has-text"),
            "selector must survive JSON embedding"
        );
        // The splitter must not leak the naive querySelectorAll(selArg) path.
        assert!(!js.contains("document.querySelectorAll(selArg)"));
    }

    #[test]
    fn inspect_element_js_uses_innermost_visible_selection() {
        // Regression (arch-review): the old flatMap expand-then-find algorithm clicked the
        // full-screen parent container center (document order starts at body). The new
        // algorithm must filter matches, prefer innermost VISIBLE nodes, and never pick an
        // outer wrapper that merely contains the real target.
        let js = inspect_element_js(None, None, Some(":text(\"测试商城\")"));
        assert!(
            js.contains("innermostVisible"),
            "must compute innermost visible set"
        );
        assert!(
            js.contains("n.contains(other)"),
            "must drop containers of other matches"
        );
        assert!(
            !js.contains("flatMap"),
            "must not use DOM-preorder flatMap expansion (clicks viewport center)"
        );
    }

    #[test]
    fn map_key_combo_maps_modifiers_and_named_keys() {
        let ctrl_a = map_key_combo("Control+a");
        assert_eq!(ctrl_a.modifiers, 2);
        assert_eq!(ctrl_a.key, "a");
        assert_eq!(ctrl_a.code, "KeyA");
        assert_eq!(ctrl_a.windows_vk, 65);
        assert_eq!(ctrl_a.commands, vec!["selectAll"]);

        let meta_shift_z = map_key_combo("Meta+Shift+z");
        assert_eq!(meta_shift_z.modifiers, 4 | 8);
        assert_eq!(meta_shift_z.key, "Z");
        assert_eq!(meta_shift_z.code, "KeyZ");
        assert_eq!(meta_shift_z.commands, vec!["redo"]);

        let enter = map_key_combo("Enter");
        assert_eq!(enter.key, "Enter");
        assert_eq!(enter.code, "Enter");
        assert_eq!(enter.windows_vk, 13);
        assert_eq!(enter.text.as_deref(), Some("\r"));
        assert!(enter.commands.is_empty());
    }

    #[test]
    fn resolve_browser_gpu_mode_handles_auto_explicit_and_fallback() {
        assert_eq!(resolve_browser_gpu_mode(None, true), BrowserGpuMode::Vulkan);
        assert_eq!(resolve_browser_gpu_mode(None, false), BrowserGpuMode::Cpu);
        assert_eq!(
            resolve_browser_gpu_mode(Some("auto"), true),
            BrowserGpuMode::Vulkan
        );
        assert_eq!(
            resolve_browser_gpu_mode(Some("  "), false),
            BrowserGpuMode::Cpu
        );
        assert_eq!(
            resolve_browser_gpu_mode(Some("VuLkAn"), false),
            BrowserGpuMode::Vulkan
        );
        assert_eq!(
            resolve_browser_gpu_mode(Some("gpu"), false),
            BrowserGpuMode::Vulkan
        );
        assert_eq!(
            resolve_browser_gpu_mode(Some("1"), false),
            BrowserGpuMode::Vulkan
        );
        assert_eq!(
            resolve_browser_gpu_mode(Some("egl"), false),
            BrowserGpuMode::GlEgl
        );
        assert_eq!(
            resolve_browser_gpu_mode(Some("gl-egl"), true),
            BrowserGpuMode::GlEgl
        );
        assert_eq!(
            resolve_browser_gpu_mode(Some("cpu"), true),
            BrowserGpuMode::Cpu
        );
        assert_eq!(
            resolve_browser_gpu_mode(Some("off"), true),
            BrowserGpuMode::Cpu
        );
        assert_eq!(
            resolve_browser_gpu_mode(Some("0"), true),
            BrowserGpuMode::Cpu
        );

        assert!(BrowserGpuMode::Vulkan.chromium_args().contains(&"--use-angle=vulkan"));
        assert!(BrowserGpuMode::GlEgl.chromium_args().contains(&"--use-angle=gl-egl"));
        assert_eq!(BrowserGpuMode::Cpu.chromium_args(), &["--disable-gpu"]);
    }
}
