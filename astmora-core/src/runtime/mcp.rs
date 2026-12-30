use std::{
    collections::{BTreeMap, HashMap},
    process::Stdio,
    sync::{Arc, Mutex as StdMutex},
    time::{Duration, Instant},
};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::{
    io::{AsyncBufRead, AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    process::{Child, ChildStdin, ChildStdout, Command},
    sync::{watch, Mutex as AsyncMutex},
};

use crate::{
    capability::{list_mcp_servers, parse_capability_id, McpServerSpec, McpTransport},
    domain::{
        redact_secrets_in_text, AgentConfig, CredentialStore, DataPaths, DomainError, HotSession,
        SessionKind,
    },
    llm::ImageAttachment,
};

use super::{engine::Runtime, meta_tools::str_arg, tools::ToolExecutionOutput};

const MCP_PROTOCOL_VERSION: &str = "2024-11-05";
const DEFAULT_MCP_TIMEOUT_SECS: u64 = 45;
const MAX_MCP_TIMEOUT_SECS: u64 = 180;
const MAX_MCP_OUTPUT_BYTES: usize = 24 * 1024;
const MAX_MCP_IMAGE_BASE64_BYTES: usize = 14 * 1024 * 1024;
const MAX_STDERR_TAIL_BYTES: usize = 4096;
const MAX_TOOL_LIST_PAGES: usize = 10;
/// Hard ceiling for a single JSON-RPC line read from a stdio MCP server's stdout. Sized to stay
/// compatible with `MAX_MCP_IMAGE_BASE64_BYTES` payloads while preventing unbounded allocation
/// from a broken/hostile server that emits endless bytes without a `\n`.
const MAX_STDIO_LINE_BYTES: usize = 32 * 1024 * 1024;

/// Application-level JSON-RPC errors keep the (healthy) connection alive; transport failures
/// (wedged pipe / EOF / oversized line / timeout / cancel) must reset it.
enum StdioRpcError {
    Rpc(String),
    Transport(String),
}

impl StdioRpcError {
    fn into_message(self) -> String {
        match self {
            Self::Rpc(m) | Self::Transport(m) => m,
        }
    }

    fn is_transport(&self) -> bool {
        matches!(self, Self::Transport(_))
    }
}

#[cfg(unix)]
mod unix_sys {
    pub const SIGKILL: i32 = 9;

    extern "C" {
        pub fn kill(pid: i32, sig: i32) -> i32;
    }
}

/// Tool descriptor returned by an MCP server's `tools/list`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct McpToolInfo {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default = "default_empty_schema", rename = "inputSchema")]
    pub input_schema: Value,
}

fn default_empty_schema() -> Value {
    json!({ "type": "object", "properties": {} })
}

/// Live handshake & tool discovery report for an MCP server.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct McpProbeResult {
    pub mcp_id: String,
    pub transport: McpTransport,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub protocol_version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub server_info: Option<Value>,
    pub tools: Vec<McpToolInfo>,
}

/// Normalized output of an MCP `tools/call` invocation.
#[derive(Clone, Debug)]
pub struct McpCallOutcome {
    pub ok: bool,
    pub is_error: bool,
    pub text: String,
    pub structured_content: Option<Value>,
    pub images: Vec<ImageAttachment>,
    pub raw_content_count: usize,
}

#[derive(Clone)]
struct CachedMcpTools {
    fingerprint: String,
    protocol_version: Option<String>,
    server_info: Option<Value>,
    tools: Vec<McpToolInfo>,
}

#[derive(Clone)]
struct HttpMcpSession {
    fingerprint: String,
    session_id: Option<String>,
    protocol_version: Option<String>,
    server_info: Option<Value>,
    next_id: u64,
}

struct StdioMcpConn {
    fingerprint: String,
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    stderr_tail: Arc<StdMutex<String>>,
    #[cfg(unix)]
    pgid: Option<i32>,
    stderr_task: Option<tokio::task::JoinHandle<()>>,
    next_id: u64,
    protocol_version: Option<String>,
    server_info: Option<Value>,
}

impl StdioMcpConn {
    /// Idempotently SIGKILL the process group created by `process_group(0)` so wrapper
    /// grandchildren (`npx` / `uvx` / `sh -c`) never survive as permanent orphans.
    #[cfg(unix)]
    fn kill_process_group_once(&mut self) {
        if let Some(pgid) = self.pgid.take() {
            if pgid > 0 {
                // SAFETY: a negative pid targets the whole process group; an already reaped
                // group simply yields ESRCH, which is intentionally ignored.
                unsafe {
                    unix_sys::kill(-pgid, unix_sys::SIGKILL);
                }
            }
        }
    }
}

impl Drop for StdioMcpConn {
    fn drop(&mut self) {
        if let Some(task) = self.stderr_task.take() {
            task.abort();
        }
        #[cfg(unix)]
        self.kill_process_group_once();
    }
}

#[derive(Default)]
struct StdioMcpSlot {
    conn: Option<StdioMcpConn>,
}

/// Native MCP JSON-RPC 2.0 client pool supporting BOTH `stdio` child-process servers and
/// Streamable `http` (`application/json` & `text/event-stream` with `Mcp-Session-Id`) servers.
#[derive(Clone)]
pub struct McpClientManager {
    http: reqwest::Client,
    stdio_pool: Arc<AsyncMutex<HashMap<String, Arc<AsyncMutex<StdioMcpSlot>>>>>,
    http_sessions: Arc<AsyncMutex<HashMap<String, HttpMcpSession>>>,
    tools_cache: Arc<AsyncMutex<HashMap<String, CachedMcpTools>>>,
    credentials: Option<CredentialStore>,
}

impl Default for McpClientManager {
    fn default() -> Self {
        Self::new()
    }
}

impl McpClientManager {
    pub fn new() -> Self {
        let http = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(15))
            .build()
            .expect("build MCP reqwest client");
        Self {
            http,
            stdio_pool: Arc::new(AsyncMutex::new(HashMap::new())),
            http_sessions: Arc::new(AsyncMutex::new(HashMap::new())),
            tools_cache: Arc::new(AsyncMutex::new(HashMap::new())),
            credentials: None,
        }
    }

    pub fn with_credentials(mut self, store: CredentialStore) -> Self {
        self.credentials = Some(store);
        self
    }

    fn resolve_vault_env(
        &self,
        spec: &McpServerSpec,
    ) -> (BTreeMap<String, String>, Vec<(String, String)>) {
        self.credentials
            .as_ref()
            .and_then(|s| s.resolve_env_for_mcp(&spec.id, &spec.env_keys).ok())
            .unwrap_or_default()
    }

    /// Close any live pooled connection and drop cached schemas for a specific MCP server ID.
    pub async fn invalidate(&self, mcp_id: &str) {
        self.tools_cache.lock().await.remove(mcp_id);
        self.http_sessions.lock().await.remove(mcp_id);
        let slot = self.stdio_pool.lock().await.remove(mcp_id);
        if let Some(slot) = slot {
            // Dropping `StdioMcpConn` kills the child process via `kill_on_drop(true)`.
            slot.lock().await.conn = None;
        }
    }

    /// Shut down every pooled stdio MCP child process cleanly.
    pub async fn shutdown(&self) {
        self.tools_cache.lock().await.clear();
        self.http_sessions.lock().await.clear();
        let slots: Vec<Arc<AsyncMutex<StdioMcpSlot>>> = {
            let mut pool = self.stdio_pool.lock().await;
            pool.drain().map(|(_, v)| v).collect()
        };
        for slot in slots {
            slot.lock().await.conn = None;
        }
    }

    /// Connect (or reuse cached session), run MCP `initialize` + `tools/list`, and return tools.
    pub async fn list_tools(
        &self,
        spec: &McpServerSpec,
        refresh: bool,
        timeout: Duration,
        cancel_rx: Option<&mut watch::Receiver<bool>>,
    ) -> Result<McpProbeResult, String> {
        let fp = spec_fingerprint(spec);
        if !refresh {
            if let Some(cached) = self.tools_cache.lock().await.get(&spec.id) {
                if cached.fingerprint == fp {
                    return Ok(McpProbeResult {
                        mcp_id: spec.id.clone(),
                        transport: spec.transport,
                        protocol_version: cached.protocol_version.clone(),
                        server_info: cached.server_info.clone(),
                        tools: cached.tools.clone(),
                    });
                }
            }
        }

        let probe = match spec.transport {
            McpTransport::Stdio => self.stdio_list_tools(spec, &fp, timeout, cancel_rx).await?,
            McpTransport::Http => {
                self.http_list_tools(spec, &fp, refresh, timeout, cancel_rx)
                    .await?
            }
        };

        self.tools_cache.lock().await.insert(
            spec.id.clone(),
            CachedMcpTools {
                fingerprint: fp,
                protocol_version: probe.protocol_version.clone(),
                server_info: probe.server_info.clone(),
                tools: probe.tools.clone(),
            },
        );
        Ok(probe)
    }

    /// Invoke an MCP tool (`tools/call`) on the target server.
    pub async fn call_tool(
        &self,
        spec: &McpServerSpec,
        tool_name: &str,
        arguments: Value,
        timeout: Duration,
        cancel_rx: Option<&mut watch::Receiver<bool>>,
    ) -> Result<McpCallOutcome, String> {
        let fp = spec_fingerprint(spec);
        let params = json!({
            "name": tool_name,
            "arguments": arguments,
        });
        let raw_result = match spec.transport {
            McpTransport::Stdio => {
                self.stdio_rpc(spec, &fp, "tools/call", params, timeout, cancel_rx)
                    .await?
            }
            McpTransport::Http => {
                self.http_rpc(spec, &fp, "tools/call", params, timeout, cancel_rx)
                    .await?
            }
        };
        let mut outcome = parse_mcp_call_result(&raw_result);
        let (_, redactions) = self.resolve_vault_env(spec);
        if !redactions.is_empty() {
            outcome.text = redact_secrets_in_text(&outcome.text, &redactions);
        }
        Ok(outcome)
    }

    async fn get_stdio_slot(&self, mcp_id: &str) -> Arc<AsyncMutex<StdioMcpSlot>> {
        let mut pool = self.stdio_pool.lock().await;
        pool.entry(mcp_id.to_owned())
            .or_insert_with(|| Arc::new(AsyncMutex::new(StdioMcpSlot::default())))
            .clone()
    }

    async fn stdio_list_tools(
        &self,
        spec: &McpServerSpec,
        fp: &str,
        timeout: Duration,
        mut cancel_rx: Option<&mut watch::Receiver<bool>>,
    ) -> Result<McpProbeResult, String> {
        let (vault_env, _) = self.resolve_vault_env(spec);
        let slot = self.get_stdio_slot(&spec.id).await;
        let mut guard = slot.lock().await;
        let conn = ensure_stdio_conn(
            &mut guard,
            spec,
            fp,
            &vault_env,
            timeout,
            cancel_rx.as_deref_mut(),
        )
        .await?;

        let mut tools = Vec::new();
        let mut cursor: Option<String> = None;
        for _ in 0..MAX_TOOL_LIST_PAGES {
            let params = match &cursor {
                Some(c) => json!({ "cursor": c }),
                None => json!({}),
            };
            let res = match conn
                .rpc_request("tools/list", params, timeout, cancel_rx.as_deref_mut())
                .await
            {
                Ok(v) => v,
                Err(e) => {
                    let transport = e.is_transport();
                    let msg = e.into_message();
                    if transport {
                        guard.conn = None;
                    }
                    return Err(msg);
                }
            };
            tools.extend(parse_tool_list_page(&res));
            cursor = res
                .get("nextCursor")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned);
            if cursor.is_none() {
                break;
            }
        }

        Ok(McpProbeResult {
            mcp_id: spec.id.clone(),
            transport: McpTransport::Stdio,
            protocol_version: conn.protocol_version.clone(),
            server_info: conn.server_info.clone(),
            tools,
        })
    }

    async fn stdio_rpc(
        &self,
        spec: &McpServerSpec,
        fp: &str,
        method: &str,
        params: Value,
        timeout: Duration,
        mut cancel_rx: Option<&mut watch::Receiver<bool>>,
    ) -> Result<Value, String> {
        let (vault_env, _) = self.resolve_vault_env(spec);
        let slot = self.get_stdio_slot(&spec.id).await;
        let mut guard = slot.lock().await;
        let conn = ensure_stdio_conn(
            &mut guard,
            spec,
            fp,
            &vault_env,
            timeout,
            cancel_rx.as_deref_mut(),
        )
        .await?;
        match conn.rpc_request(method, params, timeout, cancel_rx).await {
            Ok(v) => Ok(v),
            Err(e) => {
                let transport = e.is_transport();
                let msg = e.into_message();
                if transport {
                    // Drop potentially wedged or broken-pipe child so next invocation starts clean.
                    guard.conn = None;
                }
                Err(msg)
            }
        }
    }

    async fn http_list_tools(
        &self,
        spec: &McpServerSpec,
        fp: &str,
        refresh: bool,
        timeout: Duration,
        mut cancel_rx: Option<&mut watch::Receiver<bool>>,
    ) -> Result<McpProbeResult, String> {
        if refresh {
            self.http_sessions.lock().await.remove(&spec.id);
        }
        let session = self
            .ensure_http_session(spec, fp, timeout, cancel_rx.as_deref_mut())
            .await?;

        let mut tools = Vec::new();
        let mut cursor: Option<String> = None;
        for _ in 0..MAX_TOOL_LIST_PAGES {
            let params = match &cursor {
                Some(c) => json!({ "cursor": c }),
                None => json!({}),
            };
            let res = self
                .http_rpc(
                    spec,
                    fp,
                    "tools/list",
                    params,
                    timeout,
                    cancel_rx.as_deref_mut(),
                )
                .await?;
            tools.extend(parse_tool_list_page(&res));
            cursor = res
                .get("nextCursor")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned);
            if cursor.is_none() {
                break;
            }
        }

        let latest = self
            .http_sessions
            .lock()
            .await
            .get(&spec.id)
            .cloned()
            .unwrap_or(session);

        Ok(McpProbeResult {
            mcp_id: spec.id.clone(),
            transport: McpTransport::Http,
            protocol_version: latest.protocol_version,
            server_info: latest.server_info,
            tools,
        })
    }

    async fn ensure_http_session(
        &self,
        spec: &McpServerSpec,
        fp: &str,
        timeout: Duration,
        mut cancel_rx: Option<&mut watch::Receiver<bool>>,
    ) -> Result<HttpMcpSession, String> {
        if let Some(existing) = self.http_sessions.lock().await.get(&spec.id).cloned() {
            if existing.fingerprint == fp {
                return Ok(existing);
            }
        }

        let url = http_url(spec)?;
        let (vault_env, _) = self.resolve_vault_env(spec);
        let bearer = resolve_bearer_token(spec, &vault_env);
        let init_body = json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": {
                "protocolVersion": MCP_PROTOCOL_VERSION,
                "capabilities": {},
                "clientInfo": {
                    "name": "astmora-next",
                    "version": env!("CARGO_PKG_VERSION"),
                }
            }
        });

        let (session_id, init_val) = self
            .http_post_jsonrpc(
                &url,
                bearer.as_deref(),
                None,
                &init_body,
                Some(1),
                timeout,
                cancel_rx.as_deref_mut(),
            )
            .await
            .map_err(|e| {
                format!(
                    "MCP HTTP initialize failed for '{}': {}",
                    spec.id,
                    e.into_msg()
                )
            })?;

        let init_result = extract_jsonrpc_result(init_val.as_ref(), "initialize")?;
        let protocol_version = init_result
            .get("protocolVersion")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned);
        let server_info = init_result.get("serverInfo").cloned();

        // Best-effort `notifications/initialized` notification (202/204/empty is standard).
        let notif_body = json!({
            "jsonrpc": "2.0",
            "method": "notifications/initialized"
        });
        let _ = self
            .http_post_jsonrpc(
                &url,
                bearer.as_deref(),
                session_id.as_deref(),
                &notif_body,
                None,
                timeout.min(Duration::from_secs(10)),
                cancel_rx,
            )
            .await;

        let session = HttpMcpSession {
            fingerprint: fp.to_owned(),
            session_id,
            protocol_version,
            server_info,
            next_id: 2,
        };
        self.http_sessions
            .lock()
            .await
            .insert(spec.id.clone(), session.clone());
        Ok(session)
    }

    async fn http_rpc(
        &self,
        spec: &McpServerSpec,
        fp: &str,
        method: &str,
        params: Value,
        timeout: Duration,
        mut cancel_rx: Option<&mut watch::Receiver<bool>>,
    ) -> Result<Value, String> {
        let url = http_url(spec)?;
        let (vault_env, _) = self.resolve_vault_env(spec);
        let bearer = resolve_bearer_token(spec, &vault_env);

        for attempt in 0..2 {
            let mut session = self
                .ensure_http_session(spec, fp, timeout, cancel_rx.as_deref_mut())
                .await?;
            let req_id = {
                let mut map = self.http_sessions.lock().await;
                let entry = map
                    .entry(spec.id.clone())
                    .or_insert_with(|| session.clone());
                let id = entry.next_id;
                entry.next_id += 1;
                session.session_id = entry.session_id.clone();
                id
            };

            let body = json!({
                "jsonrpc": "2.0",
                "id": req_id,
                "method": method,
                "params": params,
            });

            match self
                .http_post_jsonrpc(
                    &url,
                    bearer.as_deref(),
                    session.session_id.as_deref(),
                    &body,
                    Some(req_id),
                    timeout,
                    cancel_rx.as_deref_mut(),
                )
                .await
            {
                Ok((new_sid, val)) => {
                    if let Some(sid) = new_sid {
                        if let Some(entry) = self.http_sessions.lock().await.get_mut(&spec.id) {
                            entry.session_id = Some(sid);
                        }
                    }
                    return extract_jsonrpc_result(val.as_ref(), method);
                }
                Err(HttpRpcErr::SessionExpired) if attempt == 0 => {
                    self.http_sessions.lock().await.remove(&spec.id);
                    continue;
                }
                Err(err) => {
                    return Err(format!(
                        "MCP HTTP {method} failed for '{}': {}",
                        spec.id,
                        err.into_msg()
                    ));
                }
            }
        }
        Err(format!(
            "MCP HTTP {method} failed for '{}': session re-initialization exhausted",
            spec.id
        ))
    }

    #[allow(clippy::too_many_arguments)]
    async fn http_post_jsonrpc(
        &self,
        url: &str,
        bearer_token: Option<&str>,
        session_id: Option<&str>,
        body: &Value,
        expected_id: Option<u64>,
        timeout: Duration,
        cancel_rx: Option<&mut watch::Receiver<bool>>,
    ) -> Result<(Option<String>, Option<Value>), HttpRpcErr> {
        let mut req = self
            .http
            .post(url)
            .header("Content-Type", "application/json")
            .header("Accept", "application/json, text/event-stream")
            .json(body);

        if let Some(token) = bearer_token {
            req = req.header("Authorization", format!("Bearer {token}"));
        }
        if let Some(sid) = session_id {
            req = req.header("Mcp-Session-Id", sid);
        }

        let fut = async {
            let resp = req
                .send()
                .await
                .map_err(|e| HttpRpcErr::Other(format!("HTTP request failed: {e}")))?;
            let status = resp.status();
            let resp_sid = resp
                .headers()
                .get("mcp-session-id")
                .and_then(|v| v.to_str().ok())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned);
            let content_type = resp
                .headers()
                .get(reqwest::header::CONTENT_TYPE)
                .and_then(|v| v.to_str().ok())
                .unwrap_or("")
                .to_ascii_lowercase();

            if (status.as_u16() == 404 || status.as_u16() == 410) && session_id.is_some() {
                return Err(HttpRpcErr::SessionExpired);
            }
            let text = resp
                .text()
                .await
                .map_err(|e| HttpRpcErr::Other(format!("read HTTP response failed: {e}")))?;
            if !status.is_success() {
                return Err(HttpRpcErr::Other(format!(
                    "HTTP {}: {}",
                    status.as_u16(),
                    truncate_utf8(text.trim(), 600)
                )));
            }
            if status.as_u16() == 202 || text.trim().is_empty() {
                return Ok((resp_sid, None));
            }
            if content_type.contains("text/event-stream") {
                let msg = parse_sse_jsonrpc(&text, expected_id).ok_or_else(|| {
                    HttpRpcErr::Other("no matching JSON-RPC payload in SSE stream".into())
                })?;
                return Ok((resp_sid, Some(msg)));
            }
            let parsed: Value = serde_json::from_str(&text)
                .map_err(|e| HttpRpcErr::Other(format!("invalid JSON response: {e}")))?;
            Ok((resp_sid, Some(parsed)))
        };

        run_with_timeout_and_cancel(fut, timeout, cancel_rx)
            .await
            .map_err(HttpRpcErr::Other)?
    }
}

enum HttpRpcErr {
    SessionExpired,
    Other(String),
}

impl HttpRpcErr {
    fn into_msg(self) -> String {
        match self {
            Self::SessionExpired => "MCP HTTP session expired".into(),
            Self::Other(m) => m,
        }
    }
}

async fn ensure_stdio_conn<'a>(
    slot: &'a mut StdioMcpSlot,
    spec: &McpServerSpec,
    fp: &str,
    vault_env: &BTreeMap<String, String>,
    timeout: Duration,
    cancel_rx: Option<&mut watch::Receiver<bool>>,
) -> Result<&'a mut StdioMcpConn, String> {
    let needs_spawn = match slot.conn.as_mut() {
        Some(existing) if existing.fingerprint == fp => {
            let waited = existing.child.try_wait();
            if let Ok(Some(_)) = &waited {
                // Direct child already exited: reap its process group so wrapper
                // grandchildren cannot linger as orphans.
                #[cfg(unix)]
                existing.kill_process_group_once();
            }
            matches!(waited, Ok(Some(_)) | Err(_))
        }
        _ => true,
    };

    if needs_spawn {
        slot.conn = None;
        let conn = spawn_stdio_conn(spec, fp, vault_env, timeout, cancel_rx).await?;
        slot.conn = Some(conn);
    }

    Ok(slot.conn.as_mut().expect("stdio conn initialized"))
}

async fn spawn_stdio_conn(
    spec: &McpServerSpec,
    fp: &str,
    vault_env: &BTreeMap<String, String>,
    timeout: Duration,
    mut cancel_rx: Option<&mut watch::Receiver<bool>>,
) -> Result<StdioMcpConn, String> {
    let command = spec
        .command
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| format!("stdio MCP server '{}' missing command", spec.id))?;

    let mut cmd = Command::new(command);
    cmd.args(&spec.args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    // Own process group so invalidate()/shutdown()/reset can reap wrapper grandchildren.
    #[cfg(unix)]
    cmd.process_group(0);
    for (k, v) in vault_env {
        // Explicit process env overrides take precedence; otherwise inject from Credential Vault.
        if std::env::var_os(k)
            .map(|val| val.is_empty())
            .unwrap_or(true)
        {
            cmd.env(k, v);
        }
    }

    let mut child = cmd.spawn().map_err(|e| {
        format!(
            "failed to spawn stdio MCP server '{}' ({command}): {e}",
            spec.id
        )
    })?;

    let stdin = child
        .stdin
        .take()
        .ok_or_else(|| format!("MCP server '{}' stdin unavailable", spec.id))?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| format!("MCP server '{}' stdout unavailable", spec.id))?;
    let stderr = child.stderr.take();

    let stderr_tail = Arc::new(StdMutex::new(String::new()));
    let stderr_task = stderr.map(|mut err_pipe| {
        let tail_ref = stderr_tail.clone();
        tokio::spawn(async move {
            let mut buf = [0u8; 1024];
            loop {
                match err_pipe.read(&mut buf).await {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        let chunk = String::from_utf8_lossy(&buf[..n]);
                        let mut guard = tail_ref.lock().expect("stderr tail poisoned");
                        guard.push_str(&chunk);
                        if guard.len() > MAX_STDERR_TAIL_BYTES {
                            let mut cut = guard.len() - MAX_STDERR_TAIL_BYTES;
                            while cut < guard.len() && !guard.is_char_boundary(cut) {
                                cut += 1;
                            }
                            let trimmed = guard[cut..].to_owned();
                            *guard = trimmed;
                        }
                    }
                }
            }
        })
    });

    #[cfg(unix)]
    let pgid = child.id().and_then(|id| i32::try_from(id).ok());

    let mut conn = StdioMcpConn {
        fingerprint: fp.to_owned(),
        child,
        stdin,
        stdout: BufReader::new(stdout),
        stderr_tail,
        #[cfg(unix)]
        pgid,
        stderr_task,
        next_id: 1,
        protocol_version: None,
        server_info: None,
    };

    let init_params = json!({
        "protocolVersion": MCP_PROTOCOL_VERSION,
        "capabilities": {},
        "clientInfo": {
            "name": "astmora-next",
            "version": env!("CARGO_PKG_VERSION"),
        }
    });
    let started = Instant::now();
    let init_result = conn
        .rpc_request("initialize", init_params, timeout, cancel_rx.as_deref_mut())
        .await
        .map_err(|e| {
            format!(
                "MCP stdio initialize failed for '{}': {}",
                spec.id,
                e.into_message()
            )
        })?;

    conn.protocol_version = init_result
        .get("protocolVersion")
        .and_then(Value::as_str)
        .map(ToOwned::to_owned);
    conn.server_info = init_result.get("serverInfo").cloned();

    let notif = json!({
        "jsonrpc": "2.0",
        "method": "notifications/initialized"
    });
    // The notification write must stay bound by timeout/cancel too, otherwise a server that
    // stopped draining stdin would wedge the slot forever during handshake.
    let remaining = timeout
        .saturating_sub(started.elapsed())
        .max(Duration::from_millis(50));
    run_with_timeout_and_cancel(
        conn.write_message(&notif),
        remaining,
        cancel_rx.as_deref_mut(),
    )
    .await
    .map_err(|e| {
        format!(
            "MCP stdio notifications/initialized failed for '{}': {e}",
            spec.id
        )
    })?
    .map_err(|e| {
        format!(
            "MCP stdio notifications/initialized failed for '{}': {e}",
            spec.id
        )
    })?;

    Ok(conn)
}

impl StdioMcpConn {
    async fn write_message(&mut self, msg: &Value) -> Result<(), String> {
        write_message_to(&mut self.stdin, msg).await
    }

    async fn rpc_request(
        &mut self,
        method: &str,
        params: Value,
        timeout: Duration,
        cancel_rx: Option<&mut watch::Receiver<bool>>,
    ) -> Result<Value, StdioRpcError> {
        let req_id = self.next_id;
        self.next_id += 1;

        let req = json!({
            "jsonrpc": "2.0",
            "id": req_id,
            "method": method,
            "params": params,
        });

        let stderr_tail = self.stderr_tail.clone();
        // Write AND read must share one timeout/cancel envelope: a server that stopped draining
        // stdin would otherwise block `write_all` forever while holding the slot lock.
        let fut = async {
            write_message_to(&mut self.stdin, &req)
                .await
                .map_err(StdioRpcError::Transport)?;

            let mut line: Vec<u8> = Vec::new();
            loop {
                line.clear();
                let n = read_bounded_line(&mut self.stdout, &mut line, MAX_STDIO_LINE_BYTES)
                    .await
                    .map_err(StdioRpcError::Transport)?;
                if n == 0 {
                    let err_tail = stderr_tail
                        .lock()
                        .expect("stderr tail poisoned")
                        .trim()
                        .to_owned();
                    return Err(StdioRpcError::Transport(if err_tail.is_empty() {
                        format!("MCP stdio server closed stdout before replying to `{method}`")
                    } else {
                        format!(
                            "MCP stdio server closed stdout before replying to `{method}` (stderr: {})",
                            truncate_utf8(&err_tail, 600)
                        )
                    }));
                }
                let Ok(val) = serde_json::from_slice::<Value>(&line) else {
                    // Tolerate stray debug logs emitted to stdout by third-party MCP servers.
                    continue;
                };
                if id_matches(val.get("id"), req_id) {
                    return extract_jsonrpc_result(Some(&val), method).map_err(StdioRpcError::Rpc);
                }
            }
        };

        run_with_timeout_and_cancel(fut, timeout, cancel_rx)
            .await
            .map_err(StdioRpcError::Transport)?
    }
}

async fn write_message_to(stdin: &mut ChildStdin, msg: &Value) -> Result<(), String> {
    let mut line = serde_json::to_string(msg).map_err(|e| e.to_string())?;
    line.push('\n');
    stdin
        .write_all(line.as_bytes())
        .await
        .map_err(|e| format!("write stdin failed: {e}"))?;
    stdin
        .flush()
        .await
        .map_err(|e| format!("flush stdin failed: {e}"))?;
    Ok(())
}

/// Read a single `\n`-terminated line into `out` without ever buffering more than `max_bytes`.
/// Returns the number of bytes consumed (`0` means EOF).
async fn read_bounded_line<R: AsyncBufRead + Unpin>(
    reader: &mut R,
    out: &mut Vec<u8>,
    max_bytes: usize,
) -> Result<usize, String> {
    let mut total = 0usize;
    loop {
        let take;
        let mut found_newline = false;
        let mut overflow = false;
        {
            let available = reader
                .fill_buf()
                .await
                .map_err(|e| format!("read stdout failed: {e}"))?;
            if available.is_empty() {
                return Ok(total);
            }
            take = match available.iter().position(|b| *b == b'\n') {
                Some(pos) => {
                    found_newline = true;
                    pos + 1
                }
                None => available.len(),
            };
            if total + take > max_bytes {
                overflow = true;
            } else {
                out.extend_from_slice(&available[..take]);
            }
        }
        reader.consume(take);
        total += take;
        if overflow {
            return Err(format!(
                "MCP stdio response line exceeds {max_bytes} bytes limit"
            ));
        }
        if found_newline {
            return Ok(total);
        }
    }
}

async fn run_with_timeout_and_cancel<T, F>(
    fut: F,
    timeout: Duration,
    mut cancel_rx: Option<&mut watch::Receiver<bool>>,
) -> Result<T, String>
where
    F: std::future::Future<Output = T>,
{
    let wait_cancel = async {
        match cancel_rx.as_mut() {
            Some(rx) => loop {
                if *rx.borrow() {
                    break;
                }
                if rx.changed().await.is_err() {
                    std::future::pending::<()>().await;
                }
            },
            None => std::future::pending::<()>().await,
        }
    };

    tokio::select! {
        biased;
        () = wait_cancel => Err("MCP request cancelled".into()),
        res = tokio::time::timeout(timeout, fut) => match res {
            Ok(v) => Ok(v),
            Err(_) => Err(format!("MCP request timed out after {}s", timeout.as_secs())),
        },
    }
}

fn id_matches(val: Option<&Value>, expected: u64) -> bool {
    match val {
        Some(Value::Number(n)) => n.as_u64() == Some(expected),
        Some(Value::String(s)) => s.parse::<u64>().ok() == Some(expected),
        _ => false,
    }
}

fn extract_jsonrpc_result(val: Option<&Value>, method: &str) -> Result<Value, String> {
    let Some(obj) = val else {
        return Err(format!("empty JSON-RPC response for `{method}`"));
    };
    if let Some(err) = obj.get("error").filter(|v| !v.is_null()) {
        let code = err.get("code").and_then(Value::as_i64).unwrap_or(-1);
        let msg = err
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("unknown JSON-RPC error");
        return Err(format!("JSON-RPC error ({code}) on `{method}`: {msg}"));
    }
    Ok(obj.get("result").cloned().unwrap_or(Value::Null))
}

fn parse_sse_jsonrpc(body: &str, expected_id: Option<u64>) -> Option<Value> {
    let mut data_lines: Vec<&str> = Vec::new();
    let mut fallback: Option<Value> = None;

    let mut flush_event = |lines: &mut Vec<&str>| -> Option<Value> {
        if lines.is_empty() {
            return None;
        }
        let payload = lines.join("\n");
        lines.clear();
        let trimmed = payload.trim();
        if trimmed.is_empty() || trimmed == "[DONE]" {
            return None;
        }
        let val = serde_json::from_str::<Value>(trimmed).ok()?;
        match expected_id {
            Some(id) if id_matches(val.get("id"), id) => Some(val),
            None => Some(val),
            Some(_) => {
                if fallback.is_none() && (val.get("result").is_some() || val.get("error").is_some())
                {
                    fallback = Some(val);
                }
                None
            }
        }
    };

    for raw_line in body.lines() {
        let line = raw_line.trim_end_matches('\r');
        if line.is_empty() {
            if let Some(found) = flush_event(&mut data_lines) {
                return Some(found);
            }
        } else if let Some(rest) = line.strip_prefix("data:") {
            data_lines.push(rest.trim_start());
        }
    }
    if let Some(found) = flush_event(&mut data_lines) {
        return Some(found);
    }
    fallback
}

fn parse_tool_list_page(result: &Value) -> Vec<McpToolInfo> {
    let Some(arr) = result.get("tools").and_then(Value::as_array) else {
        return Vec::new();
    };
    arr.iter()
        .filter_map(|item| {
            let name = item
                .get("name")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())?
                .to_owned();
            let description = item
                .get("description")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned);
            let input_schema = item
                .get("inputSchema")
                .or_else(|| item.get("input_schema"))
                .cloned()
                .unwrap_or_else(default_empty_schema);
            Some(McpToolInfo {
                name,
                description,
                input_schema,
            })
        })
        .collect()
}

fn parse_mcp_call_result(result: &Value) -> McpCallOutcome {
    let is_error = result
        .get("isError")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let structured_content = result
        .get("structuredContent")
        .filter(|v| !v.is_null())
        .cloned();

    let mut text_parts = Vec::new();
    let mut images = Vec::new();
    let mut raw_content_count = 0usize;

    if let Some(items) = result.get("content").and_then(Value::as_array) {
        raw_content_count = items.len();
        for item in items {
            let kind = item.get("type").and_then(Value::as_str).unwrap_or("");
            match kind {
                "text" => {
                    if let Some(t) = item.get("text").and_then(Value::as_str) {
                        text_parts.push(t.to_owned());
                    }
                }
                "image" => {
                    let mime = item
                        .get("mimeType")
                        .or_else(|| item.get("mime_type"))
                        .and_then(Value::as_str)
                        .unwrap_or("image/png")
                        .trim()
                        .to_owned();
                    if let Some(data) = item.get("data").and_then(Value::as_str) {
                        let clean = data.trim();
                        if !clean.is_empty() && clean.len() <= MAX_MCP_IMAGE_BASE64_BYTES {
                            images.push(ImageAttachment {
                                mime_type: mime.clone(),
                                data_base64: clean.to_owned(),
                            });
                            text_parts.push(format!("[image attachment: {mime}]"));
                        } else {
                            text_parts.push(format!(
                                "[image omitted: {mime}, {} base64 bytes]",
                                clean.len()
                            ));
                        }
                    }
                }
                "resource" => {
                    if let Some(res) = item.get("resource") {
                        let uri = res
                            .get("uri")
                            .and_then(Value::as_str)
                            .unwrap_or("(resource)");
                        if let Some(t) = res.get("text").and_then(Value::as_str) {
                            text_parts.push(format!("[resource {uri}]\n{t}"));
                        } else {
                            text_parts.push(format!("[binary resource {uri}]"));
                        }
                    }
                }
                _ => {
                    text_parts.push(item.to_string());
                }
            }
        }
    }

    let mut combined = text_parts.join("\n");
    if combined.trim().is_empty() {
        if let Some(sc) = &structured_content {
            combined = serde_json::to_string_pretty(sc).unwrap_or_else(|_| sc.to_string());
        } else if !result.is_null() && raw_content_count == 0 {
            combined = result.to_string();
        }
    }

    McpCallOutcome {
        ok: !is_error,
        is_error,
        text: truncate_utf8(&combined, MAX_MCP_OUTPUT_BYTES),
        structured_content,
        images,
        raw_content_count,
    }
}

fn spec_fingerprint(spec: &McpServerSpec) -> String {
    format!(
        "{:?}|{:?}|{}|{:?}|{}|{}|{}",
        spec.transport,
        spec.command,
        spec.args.join("\x1f"),
        spec.url,
        spec.env_keys.join(","),
        spec.enabled,
        spec.updated_at.to_rfc3339()
    )
}

fn http_url(spec: &McpServerSpec) -> Result<String, String> {
    spec.url
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .ok_or_else(|| format!("HTTP MCP server '{}' missing url", spec.id))
}

fn resolve_bearer_token(
    spec: &McpServerSpec,
    vault_env: &BTreeMap<String, String>,
) -> Option<String> {
    spec.env_keys
        .iter()
        .find_map(|key| {
            std::env::var(key)
                .ok()
                .map(|val| val.trim().to_owned())
                .filter(|val| !val.is_empty())
                .or_else(|| {
                    vault_env
                        .get(key)
                        .map(|val| val.trim().to_owned())
                        .filter(|val| !val.is_empty())
                })
        })
        .or_else(|| {
            vault_env
                .values()
                .map(|val| val.trim().to_owned())
                .find(|val| !val.is_empty())
        })
}

fn truncate_utf8(input: &str, max_bytes: usize) -> String {
    if input.len() <= max_bytes {
        return input.to_owned();
    }
    let mut end = max_bytes;
    while end > 0 && !input.is_char_boundary(end) {
        end -= 1;
    }
    format!(
        "{}\n... [truncated {} bytes]",
        &input[..end],
        input.len().saturating_sub(end)
    )
}

/// Resolve enabled MCP servers accessible to the given agent & session under single-capability scoping:
/// - Global servers (`plugin_id = None`) are accessible everywhere.
/// - Plugin-bound servers (`plugin_id = Some(pid)`) are accessible to:
///   - `intelligence-hub` (architect / forge privilege),
///   - any `Fork` / `Background` window whose mounted `session.capability` matches `pid`,
///   - any `Main` session (or unscoped window) whose `agent.plugins` contains `pid`.
pub fn resolve_session_mcp_servers(
    paths: &DataPaths,
    agent: &AgentConfig,
    session: &HotSession,
) -> Vec<McpServerSpec> {
    resolve_session_mcp_servers_with_caps(paths, None, None, agent, session)
}

/// Resolve enabled MCP servers accessible to the given agent & session under single-capability
/// and brain-plane (`PluginBrainScope`) scoping:
/// - Global servers (`plugin_id = None`) are accessible everywhere.
/// - Plugin-bound servers (`plugin_id = Some(pid)` or `id = "plugin-<pid>"`) respect:
///   1. `disabled_plugins` (never exposed when disabled);
///   2. `PluginManifest::brain_scope` (`back_brain` plugins only mount in `brain-ops`, never in `main`);
///   3. explicit `agent.plugins` membership, window capability, or Hub `default_back_brain_mount`.
pub fn resolve_session_mcp_servers_with_caps(
    paths: &DataPaths,
    capabilities: Option<&crate::capability::CapabilityRegistry>,
    disabled_plugins: Option<&std::collections::HashSet<String>>,
    agent: &AgentConfig,
    session: &HotSession,
) -> Vec<McpServerSpec> {
    if matches!(session.kind, SessionKind::Compact | SessionKind::Review) {
        return Vec::new();
    }
    let specs = match list_mcp_servers(paths) {
        Ok(v) => v,
        Err(_) => return Vec::new(),
    };
    let is_back_brain = crate::domain::HubBrainRole::from_session_id(&session.id).is_some()
        || crate::domain::is_live_branch_session_id(&session.id);
    let window_cap = crate::domain::HubForkRole::plugin_capability(session.capability.as_deref())
        .and_then(parse_capability_id);
    let mut resolved: Vec<McpServerSpec> = specs
        .into_iter()
        .filter(|s| s.enabled)
        .filter(|s| {
            let effective_pid = s
                .plugin_id
                .as_deref()
                .or_else(|| s.id.strip_prefix("plugin-"));
            let Some(pid) = effective_pid else {
                return true;
            };
            if let Some(disabled) = disabled_plugins {
                if disabled.contains(pid) || disabled.contains(&pid.to_ascii_lowercase()) {
                    return false;
                }
            }
            let (brain_scope, default_hub_back_brain) = capabilities
                .map(|c| c.plugin_brain_scope(pid))
                .unwrap_or((crate::capability::PluginBrainScope::All, false));
            if !brain_scope.matches_session(is_back_brain) {
                return false;
            }
            if is_back_brain && agent.is_hub && default_hub_back_brain {
                return true;
            }
            if s.id.starts_with("plugin-") {
                return agent.has_plugin(pid);
            }
            if agent.is_hub {
                return true;
            }
            if matches!(session.kind, SessionKind::Fork | SessionKind::Background) {
                if let Some(cap) = window_cap {
                    return cap == pid;
                }
            }
            agent.has_plugin(pid)
        })
        .collect();
    resolved.sort_by(|a, b| a.id.cmp(&b.id));
    resolved
}

/// Render a compact, zero-schema-bloat progressive-disclosure MCP server directory for prompts.
pub fn render_mcp_prompt_section(servers: &[McpServerSpec]) -> String {
    if servers.is_empty() {
        return String::new();
    }
    let mut lines = Vec::with_capacity(servers.len() + 2);
    lines.push("## Connected MCP Servers (invoke via `mcp_call`)".to_owned());
    for s in servers {
        let transport = match s.transport {
            McpTransport::Stdio => "stdio",
            McpTransport::Http => "http",
        };
        let scope = s
            .plugin_id
            .as_deref()
            .map(|p| format!("plugin:{p}"))
            .unwrap_or_else(|| "global".to_owned());
        let desc = if s.description.trim().is_empty() {
            "external MCP tool server"
        } else {
            s.description.trim()
        };
        lines.push(format!("- `{}` ({transport} · {scope}): {desc}", s.id));
    }
    lines.push(
        "Use `mcp_call(action: \"list_tools\", mcp_id: \"<id>\")` on demand to inspect tool schemas, then `mcp_call(action: \"call_tool\", mcp_id: \"<id>\", tool_name: \"...\", arguments: {...})` to execute."
            .to_owned(),
    );
    lines.join("\n")
}

impl Runtime {
    /// Live-probe an enabled registered MCP server (`initialize` + `tools/list`, bypassing cache).
    pub async fn probe_mcp_server(&self, mcp_id: &str) -> Result<McpProbeResult, DomainError> {
        let specs = list_mcp_servers(self.agents.paths())?;
        let spec = specs
            .into_iter()
            .find(|s| s.id == mcp_id)
            .ok_or_else(|| DomainError::InvalidInput(format!("MCP server not found: {mcp_id}")))?;
        if !spec.enabled {
            return Err(DomainError::InvalidInput(format!(
                "MCP server '{}' is disabled",
                spec.id
            )));
        }
        self.mcp
            .list_tools(
                &spec,
                true,
                Duration::from_secs(DEFAULT_MCP_TIMEOUT_SECS),
                None,
            )
            .await
            .map_err(DomainError::Storage)
    }

    /// Execute the native `mcp_call` tool (`list_servers` | `list_tools` | `call_tool`).
    pub(super) async fn exec_mcp_call(
        &self,
        agent: &AgentConfig,
        session: &HotSession,
        args: &Value,
        cancel_rx: &mut watch::Receiver<bool>,
    ) -> ToolExecutionOutput {
        self.exec_mcp_call_scoped(agent, session, args, cancel_rx, None)
            .await
    }

    /// `plugin_scope` limits plugin-bound servers to one mounted capability.
    /// Global servers (`plugin_id` empty) stay visible. `None` keeps the agent's normal set.
    pub(super) async fn exec_mcp_call_scoped(
        &self,
        agent: &AgentConfig,
        session: &HotSession,
        args: &Value,
        cancel_rx: &mut watch::Receiver<bool>,
        plugin_scope: Option<&str>,
    ) -> ToolExecutionOutput {
        let action = str_arg(args, "action")
            .unwrap_or("list_servers")
            .to_ascii_lowercase();
        let disabled = self.disabled_plugins();
        let mut allowed = resolve_session_mcp_servers_with_caps(
            self.agents.paths(),
            Some(&self.capabilities),
            Some(&disabled),
            agent,
            session,
        );
        if let Some(scope) = plugin_scope.map(str::trim).filter(|s| !s.is_empty()) {
            allowed.retain(|server| {
                match server
                    .plugin_id
                    .as_deref()
                    .or_else(|| server.id.strip_prefix("plugin-"))
                {
                    None => true,
                    Some(pid) => pid == scope,
                }
            });
        }

        match action.as_str() {
            "list_servers" => {
                let items: Vec<Value> = allowed
                    .iter()
                    .map(|s| {
                        let (vault_env, _) = self.mcp.resolve_vault_env(s);
                        let env_status: serde_json::Map<String, Value> = s
                            .env_keys
                            .iter()
                            .map(|k| {
                                let present = std::env::var(k)
                                    .ok()
                                    .map(|v| !v.trim().is_empty())
                                    .unwrap_or(false)
                                    || vault_env
                                        .get(k)
                                        .map(|v| !v.trim().is_empty())
                                        .unwrap_or(false);
                                (k.clone(), Value::Bool(present))
                            })
                            .collect();
                        json!({
                            "mcp_id": s.id,
                            "transport": s.transport,
                            "description": s.description,
                            "plugin_id": s.plugin_id,
                            "env_keys_present": env_status,
                        })
                    })
                    .collect();
                ToolExecutionOutput::ok_json(json!({
                    "ok": true,
                    "servers": items,
                }))
            }
            "list_tools" => {
                let Some(mcp_id) = str_arg(args, "mcp_id")
                    .or_else(|| str_arg(args, "server"))
                    .or_else(|| str_arg(args, "id"))
                else {
                    return ToolExecutionOutput::err("missing required parameter: mcp_id");
                };
                let Some(spec) = allowed.iter().find(|s| s.id == mcp_id) else {
                    return ToolExecutionOutput::err(format!(
                        "MCP server '{mcp_id}' is not registered, disabled, or outside this session's mounted capability scope"
                    ));
                };
                let refresh = args.get("refresh").and_then(Value::as_bool).unwrap_or(false);
                let timeout = Duration::from_secs(
                    args.get("timeout_sec")
                        .and_then(Value::as_u64)
                        .unwrap_or(DEFAULT_MCP_TIMEOUT_SECS)
                        .clamp(1, MAX_MCP_TIMEOUT_SECS),
                );
                match self
                    .mcp
                    .list_tools(spec, refresh, timeout, Some(cancel_rx))
                    .await
                {
                    Ok(probe) => ToolExecutionOutput::ok_json(json!({
                        "ok": true,
                        "mcp_id": probe.mcp_id,
                        "transport": probe.transport,
                        "protocol_version": probe.protocol_version,
                        "server_info": probe.server_info,
                        "tools": probe.tools,
                    })),
                    Err(e) => ToolExecutionOutput::err(e),
                }
            }
            "call_tool" => {
                let Some(mcp_id) = str_arg(args, "mcp_id")
                    .or_else(|| str_arg(args, "server"))
                    .or_else(|| str_arg(args, "id"))
                else {
                    return ToolExecutionOutput::err("missing required parameter: mcp_id");
                };
                let Some(tool_name) = str_arg(args, "tool_name")
                    .or_else(|| str_arg(args, "tool"))
                    .or_else(|| str_arg(args, "name"))
                else {
                    return ToolExecutionOutput::err("missing required parameter: tool_name");
                };
                let Some(spec) = allowed.iter().find(|s| s.id == mcp_id) else {
                    return ToolExecutionOutput::err(format!(
                        "MCP server '{mcp_id}' is not registered, disabled, or outside this session's mounted capability scope"
                    ));
                };
                let arguments = match args.get("arguments") {
                    None | Some(Value::Null) => json!({}),
                    Some(v @ Value::Object(_)) => v.clone(),
                    Some(_) => {
                        return ToolExecutionOutput::err("parameter `arguments` must be a JSON object");
                    }
                };
                let timeout = Duration::from_secs(
                    args.get("timeout_sec")
                        .and_then(Value::as_u64)
                        .unwrap_or(DEFAULT_MCP_TIMEOUT_SECS)
                        .clamp(1, MAX_MCP_TIMEOUT_SECS),
                );

                match self
                    .mcp
                    .call_tool(spec, tool_name, arguments, timeout, Some(cancel_rx))
                    .await
                {
                    Ok(outcome) => {
                        let _ = self.archive.record_event(
                            &agent.id,
                            &session.id,
                            "mcp_tool_called",
                            &json!({
                                "mcp_id": spec.id,
                                "tool_name": tool_name,
                                "ok": outcome.ok,
                                "is_error": outcome.is_error,
                                "image_count": outcome.images.len(),
                            }),
                        );
                        ToolExecutionOutput {
                            ok: outcome.ok,
                            content: json!({
                                "ok": outcome.ok,
                                "mcp_id": spec.id,
                                "tool_name": tool_name,
                                "is_error": outcome.is_error,
                                "text": outcome.text,
                                "structured_content": outcome.structured_content,
                                "image_count": outcome.images.len(),
                                "content_blocks": outcome.raw_content_count,
                            })
                            .to_string(),
                            images: outcome.images,
                            tool_path: Some(format!("mcp://{}/{}", spec.id, tool_name)),
                            tool_paths: Vec::new(),
                            fork_done_summary: None,
                            compact_applied: None,
                            error_code: None,
                            spilled_path: None,
                        }
                    }
                    Err(e) => {
                        let _ = self.archive.record_event(
                            &agent.id,
                            &session.id,
                            "mcp_tool_called",
                            &json!({
                                "mcp_id": spec.id,
                                "tool_name": tool_name,
                                "ok": false,
                                "error": e,
                            }),
                        );
                        ToolExecutionOutput::err(e)
                    }
                }
            }
            other => ToolExecutionOutput::err(format!(
                "invalid mcp_call action '{other}' (expected 'list_servers', 'list_tools', or 'call_tool')"
            )),
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::path::{Path, PathBuf};
    use std::time::Instant;

    const MOCK_PY: &str = r#"
import json, os, sys, time

mode = sys.argv[1] if len(sys.argv) > 1 else "normal"

def send(obj):
    sys.stdout.write(json.dumps(obj) + "\n")
    sys.stdout.flush()

while True:
    line = sys.stdin.readline()
    if not line:
        break
    line = line.strip()
    if not line:
        continue
    try:
        req = json.loads(line)
    except Exception:
        continue
    method = req.get("method")
    rid = req.get("id")
    if method == "initialize":
        send({"jsonrpc": "2.0", "id": rid, "result": {
            "protocolVersion": "2024-11-05",
            "serverInfo": {"name": "issue11-mock", "version": "1"}}})
        continue
    if method == "notifications/initialized":
        if mode == "noread":
            time.sleep(30)
            sys.exit(0)
        continue
    if method == "tools/list":
        send({"jsonrpc": "2.0", "id": rid, "result": {"tools": [
            {"name": "pid", "inputSchema": {"type": "object", "properties": {}}}]}})
        continue
    if method == "tools/call":
        name = (req.get("params") or {}).get("name")
        if mode == "huge":
            pad = "A" * (33 * 1024 * 1024)
            sys.stdout.write(json.dumps({"jsonrpc": "2.0", "id": rid, "result": {
                "content": [{"type": "text", "text": pad}]}}) + "\n")
            sys.stdout.flush()
            time.sleep(5)
            sys.exit(0)
        if name == "bad":
            send({"jsonrpc": "2.0", "id": rid,
                  "error": {"code": -32602, "message": "bad param"}})
            continue
        if name == "die":
            os._exit(0)
        send({"jsonrpc": "2.0", "id": rid, "result": {"content": [
            {"type": "text", "text": str(os.getpid())}]}})
        continue
    send({"jsonrpc": "2.0", "id": rid,
          "error": {"code": -32601, "message": "method not found"}})
"#;

    fn write_mock(dir: &Path) -> PathBuf {
        let p = dir.join("mock_mcp.py");
        std::fs::write(&p, MOCK_PY).expect("write mock script");
        p
    }

    fn stdio_spec(id: &str, script: &str) -> McpServerSpec {
        McpServerSpec {
            id: id.to_owned(),
            transport: McpTransport::Stdio,
            description: "issue-11 regression mock".to_owned(),
            command: Some("sh".to_owned()),
            args: vec!["-c".to_owned(), script.to_owned()],
            url: None,
            env_keys: Vec::new(),
            plugin_id: None,
            enabled: true,
            updated_at: chrono::Utc::now(),
        }
    }

    async fn call_pid(mgr: &McpClientManager, spec: &McpServerSpec, timeout: Duration) -> String {
        let out = mgr
            .call_tool(spec, "pid", json!({}), timeout, None)
            .await
            .expect("mock tools/call(pid) must succeed");
        out.text.trim().to_owned()
    }

    /// Zombie processes still answer `kill(pid, 0)`, so treat `Z` state as gone.
    fn pid_gone(pid: i32) -> bool {
        match std::fs::read_to_string(format!("/proc/{pid}/stat")) {
            Ok(stat) => match stat.rsplit(')').next() {
                Some(rest) if rest.trim_start().starts_with('Z') => true,
                _ => false,
            },
            Err(_) => true,
        }
    }

    fn marker_pids(marker: &str) -> Vec<i32> {
        let mut found = Vec::new();
        let Ok(rd) = std::fs::read_dir("/proc") else {
            return found;
        };
        for entry in rd.flatten() {
            let Ok(pid) = entry.file_name().to_string_lossy().parse::<i32>() else {
                continue;
            };
            let Ok(cmd) = std::fs::read(entry.path().join("cmdline")) else {
                continue;
            };
            if String::from_utf8_lossy(&cmd).contains(marker) {
                found.push(pid);
            }
        }
        found
    }

    fn reap_marker(marker: &str) -> Vec<i32> {
        let residual = marker_pids(marker);
        for pid in &residual {
            let _ = std::process::Command::new("kill")
                .args(["-9", &pid.to_string()])
                .status();
        }
        residual
    }

    /// Unit-level guard for the bounded line reader used by every stdio JSON-RPC reply.
    #[tokio::test]
    async fn read_bounded_line_is_bounded_and_line_aware() {
        let mut reader = BufReader::new(&b"{\"a\":1}\n{\"b\":2}\n"[..]);
        let mut out = Vec::new();
        let n = read_bounded_line(&mut reader, &mut out, 1024)
            .await
            .unwrap();
        assert_eq!(n, 8);
        assert_eq!(out, b"{\"a\":1}\n");

        let data = vec![b'A'; 4096];
        let mut reader = BufReader::new(&data[..]);
        let mut out = Vec::new();
        let err = read_bounded_line(&mut reader, &mut out, 64)
            .await
            .expect_err("oversized no-newline payload must be rejected");
        assert!(err.contains("exceeds"), "unexpected error: {err}");
        assert!(out.len() <= 64, "buffer grew past the limit: {}", out.len());
    }

    /// Red test 1: an application-level JSON-RPC error must NOT kill a healthy stateful conn.
    #[tokio::test]
    async fn app_level_jsonrpc_error_keeps_healthy_conn() {
        let dir = tempfile::tempdir().unwrap();
        let py = write_mock(dir.path());
        let spec = stdio_spec(
            "issue11-app-error",
            &format!("exec python3 -u {} normal", py.display()),
        );
        let mgr = McpClientManager::new();
        let t = Duration::from_secs(15);

        let pid1 = call_pid(&mgr, &spec, t).await;
        let bad = mgr.call_tool(&spec, "bad", json!({}), t, None).await;
        let err = bad.expect_err("bad param must return an error");
        assert!(
            err.contains("-32602"),
            "expected JSON-RPC -32602, got: {err}"
        );
        let pid2 = call_pid(&mgr, &spec, t).await;
        assert_eq!(
            pid1, pid2,
            "healthy stateful MCP conn was killed by an application-level JSON-RPC error"
        );

        // Transport break must still reset the connection (new pid).
        let died = mgr.call_tool(&spec, "die", json!({}), t, None).await;
        assert!(
            died.is_err(),
            "closed stdout must surface a transport error"
        );
        let pid3 = call_pid(&mgr, &spec, t).await;
        assert_ne!(pid2, pid3, "transport break must restart the stdio conn");
        mgr.shutdown().await;
    }

    /// Red test 2: grandchildren of a stdio MCP wrapper must be reaped on invalidate().
    #[tokio::test]
    async fn unix_process_group_orphans_are_reaped() {
        let dir = tempfile::tempdir().unwrap();
        let py = write_mock(dir.path());
        let pidfile = dir.path().join("grandchild.pid");
        let marker = format!("ISSUE11ORPHAN{}", std::process::id());
        let script = format!(
            "bash -c 'exec -a {marker} sleep 60' & echo $! > {pidfile}; exec python3 -u {py} normal",
            marker = marker,
            pidfile = pidfile.display(),
            py = py.display()
        );
        let spec = stdio_spec("issue11-orphan", &script);
        let mgr = McpClientManager::new();
        let t = Duration::from_secs(15);

        let _ = call_pid(&mgr, &spec, t).await;
        let grandchild: i32 = std::fs::read_to_string(&pidfile)
            .expect("grandchild pid file")
            .trim()
            .parse()
            .expect("grandchild pid");
        assert!(
            !pid_gone(grandchild),
            "grandchild should be alive before invalidate"
        );

        mgr.invalidate("issue11-orphan").await;

        let deadline = Instant::now() + Duration::from_millis(500);
        let mut reaped = false;
        while Instant::now() < deadline {
            if pid_gone(grandchild) {
                reaped = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let residual = reap_marker(&marker);
        mgr.shutdown().await;

        assert!(reaped, "grandchild pid {grandchild} survived invalidate()");
        assert!(
            residual.is_empty(),
            "residual orphan processes still alive: {residual:?}"
        );
    }

    /// Answers `initialize` (id=1) and then stops reading stdin while keeping the read end open.
    const NOREAD_SH: &str = r#"IFS= read -r _init; printf '%s\n' '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":"2024-11-05","serverInfo":{"name":"issue11-mock","version":"1"}}}'; exec sleep 30"#;

    /// Red test 3: a full stdin pipe must stay bound by timeout/cancel instead of wedging the slot.
    #[tokio::test]
    async fn full_stdin_pipe_write_is_bounded_by_timeout() {
        let spec = stdio_spec("issue11-write", NOREAD_SH);
        let mgr = McpClientManager::new();
        let blob = json!({ "blob": "A".repeat(256 * 1024) });

        let started = Instant::now();
        let res = tokio::time::timeout(
            Duration::from_millis(1500),
            mgr.call_tool(&spec, "pid", blob, Duration::from_millis(300), None),
        )
        .await;
        let elapsed = started.elapsed();
        assert!(
            res.is_ok(),
            "call_tool blocked >1.5s: stdin write bypasses timeout/cancel and wedges the slot"
        );
        assert!(
            res.unwrap().is_err(),
            "blocked write must surface a timeout error"
        );
        assert!(elapsed < Duration::from_millis(1500));

        tokio::time::timeout(Duration::from_millis(1500), mgr.invalidate("issue11-write"))
            .await
            .expect("invalidate deadlocked behind a wedged slot");
        mgr.shutdown().await;
    }

    /// Red test 4: an oversized stdout line must fail boundedly and reset the conn.
    #[tokio::test]
    async fn oversized_stdout_line_is_bounded_and_resets_conn() {
        let dir = tempfile::tempdir().unwrap();
        let py = write_mock(dir.path());
        let spec = stdio_spec(
            "issue11-huge",
            &format!("exec python3 -u {} huge", py.display()),
        );
        let mgr = McpClientManager::new();

        let res = mgr
            .call_tool(&spec, "pid", json!({}), Duration::from_secs(30), None)
            .await;
        assert!(
            res.is_err(),
            "oversized no-newline stdout line must be rejected instead of parsed"
        );

        let slot = mgr
            .stdio_pool
            .lock()
            .await
            .get("issue11-huge")
            .cloned()
            .expect("stdio slot");
        let conn_alive = slot.lock().await.conn.is_some();
        assert!(!conn_alive, "oversized line must reset the stdio conn");
        mgr.shutdown().await;
    }
}
