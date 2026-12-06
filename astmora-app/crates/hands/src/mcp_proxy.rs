use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::Duration,
};

use serde_json::{json, Value};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    sync::{mpsc, oneshot},
};
use uuid::Uuid;

const MCP_TUNNEL_TIMEOUT: Duration = Duration::from_secs(330);
const MAX_HTTP_BODY_BYTES: usize = 4 * 1024 * 1024;

#[derive(Debug)]
pub struct McpTunnelReply {
    pub status: u16,
    pub body: Option<Value>,
}

/// Thin local loopback HTTP/1.1 server that bridges MCP JSON-RPC requests from local ACP
/// subprocesses (ACP-compatible CLI agents) over the existing `/ws` connection to the cloud server.
#[derive(Clone)]
pub struct McpTunnelProxy {
    base_url: Arc<Mutex<Option<String>>>,
    outbound: Arc<Mutex<Option<mpsc::UnboundedSender<String>>>>,
    pending: Arc<Mutex<HashMap<String, oneshot::Sender<McpTunnelReply>>>>,
}

impl Default for McpTunnelProxy {
    fn default() -> Self {
        Self::new()
    }
}

impl McpTunnelProxy {
    pub fn new() -> Self {
        Self {
            base_url: Arc::new(Mutex::new(None)),
            outbound: Arc::new(Mutex::new(None)),
            pending: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    pub fn set_outbound(&self, tx: mpsc::UnboundedSender<String>) {
        *self.outbound.lock().unwrap_or_else(|e| e.into_inner()) = Some(tx);
    }

    pub async fn ensure_started(&self) -> Result<String, String> {
        if let Some(url) = self
            .base_url
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
        {
            return Ok(url);
        }
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .map_err(|e| format!("bind local MCP tunnel proxy: {e}"))?;
        let addr = listener
            .local_addr()
            .map_err(|e| format!("local MCP proxy addr: {e}"))?;
        let url = format!("http://127.0.0.1:{}", addr.port());
        {
            let mut guard = self.base_url.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(existing) = guard.as_ref() {
                return Ok(existing.clone());
            }
            *guard = Some(url.clone());
        }
        let proxy = self.clone();
        tokio::spawn(async move {
            loop {
                match listener.accept().await {
                    Ok((stream, _)) => {
                        let p = proxy.clone();
                        tokio::spawn(async move {
                            let _ = p.handle_http_conn(stream).await;
                        });
                    }
                    Err(_) => break,
                }
            }
        });
        Ok(url)
    }

    pub fn resolve_response(&self, request_id: &str, status: u16, body: Option<Value>) {
        let tx = self
            .pending
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(request_id);
        if let Some(tx) = tx {
            let _ = tx.send(McpTunnelReply { status, body });
        }
    }

    async fn handle_http_conn(&self, mut stream: TcpStream) -> Result<(), String> {
        let mut buf = Vec::with_capacity(4096);
        let mut tmp = [0u8; 4096];
        let header_end = loop {
            let n = stream
                .read(&mut tmp)
                .await
                .map_err(|e| format!("read mcp http request: {e}"))?;
            if n == 0 {
                return Ok(());
            }
            buf.extend_from_slice(&tmp[..n]);
            if let Some(pos) = find_header_end(&buf) {
                break pos;
            }
            if buf.len() > 64 * 1024 {
                write_http(&mut stream, 431, Some(&json!({ "error": "headers too large" }))).await;
                return Ok(());
            }
        };

        let (method, path_only, query_opt, content_len) = {
            let header_text = String::from_utf8_lossy(&buf[..header_end]);
            let mut lines = header_text.lines();
            let req_line = lines.next().unwrap_or("");
            let mut parts = req_line.split_whitespace();
            let method = parts.next().unwrap_or("").to_ascii_uppercase();
            let raw_path = parts.next().unwrap_or("/");
            let (path_only, query_opt) = match raw_path.split_once('?') {
                Some((p, q)) => (p.to_owned(), (!q.is_empty()).then(|| q.to_owned())),
                None => (raw_path.to_owned(), None),
            };

            let mut content_len = 0usize;
            for line in lines {
                if let Some((k, v)) = line.split_once(':') {
                    if k.trim().eq_ignore_ascii_case("content-length") {
                        content_len = v.trim().parse::<usize>().unwrap_or(0);
                    }
                }
            }
            (method, path_only, query_opt, content_len)
        };
        if method == "GET" {
            write_http(&mut stream, 405, None).await;
            return Ok(());
        }
        if method == "DELETE" {
            write_http(&mut stream, 200, None).await;
            return Ok(());
        }
        if content_len > MAX_HTTP_BODY_BYTES {
            write_http(&mut stream, 413, Some(&json!({ "error": "payload too large" }))).await;
            return Ok(());
        }

        let body_start = header_end + 4;
        while buf.len() < body_start + content_len {
            let n = stream
                .read(&mut tmp)
                .await
                .map_err(|e| format!("read mcp http body: {e}"))?;
            if n == 0 {
                break;
            }
            buf.extend_from_slice(&tmp[..n]);
        }
        let body_slice = &buf[body_start..buf.len().min(body_start + content_len)];
        let payload: Value = serde_json::from_slice(body_slice).unwrap_or(Value::Null);

        let agent_id = path_only
            .strip_prefix("/api/mcp/")
            .unwrap_or("")
            .trim_matches('/')
            .to_owned();
        if agent_id.is_empty() {
            write_http(&mut stream, 404, Some(&json!({ "error": "missing agent_id" }))).await;
            return Ok(());
        }

        let outbound = self
            .outbound
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let Some(tx) = outbound else {
            write_http(
                &mut stream,
                503,
                Some(&json!({ "error": "websocket tunnel not connected" })),
            )
            .await;
            return Ok(());
        };

        let request_id = format!("mcp-{}", Uuid::new_v4().simple());
        let (done_tx, done_rx) = oneshot::channel();
        self.pending
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(request_id.clone(), done_tx);

        let frame = json!({
            "type": "acp_mcp_request",
            "requestId": request_id,
            "agentId": agent_id,
            "query": query_opt,
            "payload": payload,
        });
        if tx.send(frame.to_string()).is_err() {
            self.pending
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&request_id);
            write_http(
                &mut stream,
                503,
                Some(&json!({ "error": "websocket tunnel closed" })),
            )
            .await;
            return Ok(());
        }

        match tokio::time::timeout(MCP_TUNNEL_TIMEOUT, done_rx).await {
            Ok(Ok(reply)) => {
                write_http(&mut stream, reply.status, reply.body.as_ref()).await;
            }
            _ => {
                self.pending
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(&request_id);
                write_http(
                    &mut stream,
                    504,
                    Some(&json!({ "error": "cloud MCP tunnel timed out" })),
                )
                .await;
            }
        }
        Ok(())
    }
}

fn find_header_end(buf: &[u8]) -> Option<usize> {
    buf.windows(4).position(|w| w == b"\r\n\r\n")
}

async fn write_http(stream: &mut TcpStream, status: u16, body: Option<&Value>) {
    let reason = match status {
        200 => "OK",
        202 => "Accepted",
        401 => "Unauthorized",
        404 => "Not Found",
        405 => "Method Not Allowed",
        413 => "Payload Too Large",
        431 => "Request Header Fields Too Large",
        503 => "Service Unavailable",
        504 => "Gateway Timeout",
        _ => "Internal Server Error",
    };
    let body_bytes = body
        .map(|v| serde_json::to_vec(v).unwrap_or_default())
        .unwrap_or_default();
    let header = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body_bytes.len()
    );
    let _ = stream.write_all(header.as_bytes()).await;
    if !body_bytes.is_empty() {
        let _ = stream.write_all(&body_bytes).await;
    }
    let _ = stream.flush().await;
}
