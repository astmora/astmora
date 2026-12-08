use std::sync::Arc;

use serde_json::Value;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    task::JoinHandle,
};
use uuid::Uuid;

use astmora_core::runtime::{McpBridgeContext, McpBridgeResponse, Runtime};

const MAX_BRIDGE_REQUEST_BYTES: usize = 2 * 1024 * 1024;

/// Start a zero-dependency loopback HTTP/1.1 MCP Bridge (`POST /api/mcp/<agent_id>`)
/// on an ephemeral `127.0.0.1` port and wire it into `Runtime::configure_mcp_bridge`.
///
/// This lets external ACP subprocesses (any ACP-compatible CLI agent)
/// launched from standalone `astmora-core tui` / `run` / `rpc` invoke Astmora's native
/// `memory_recall` (SQLite FTS5 cold history + hot memory), `memory_write`, and `schedule`.
pub(crate) async fn start_loopback_mcp_bridge(runtime: Runtime) -> Option<JoinHandle<()>> {
    let listener = TcpListener::bind("127.0.0.1:0").await.ok()?;
    let port = listener.local_addr().ok()?.port();
    let token = format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple());
    let base_url = format!("http://127.0.0.1:{port}");
    runtime.configure_mcp_bridge(&base_url, &token);

    let rt = Arc::new(runtime);
    let handle = tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                break;
            };
            let rt_conn = rt.clone();
            tokio::spawn(async move {
                let _ = handle_connection(stream, rt_conn).await;
            });
        }
    });
    Some(handle)
}

async fn handle_connection(mut stream: TcpStream, runtime: Arc<Runtime>) -> std::io::Result<()> {
    let mut buf = Vec::with_capacity(4096);
    let mut tmp = [0u8; 4096];

    // 1. Read HTTP request headers until `\r\n\r\n`.
    let header_end = loop {
        let n = stream.read(&mut tmp).await?;
        if n == 0 {
            return Ok(());
        }
        buf.extend_from_slice(&tmp[..n]);
        if let Some(pos) = find_header_end(&buf) {
            break pos;
        }
        if buf.len() > 64 * 1024 {
            write_http(&mut stream, 431, "Request Header Fields Too Large", b"").await?;
            return Ok(());
        }
    };

    let header_text = String::from_utf8_lossy(&buf[..header_end]).into_owned();
    let mut lines = header_text.lines();
    let request_line = lines.next().unwrap_or("");
    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or("").to_owned();
    let raw_target = parts.next().unwrap_or("");
    let (path, query_opt) = match raw_target.split_once('?') {
        Some((p, q)) => (p.to_owned(), (!q.is_empty()).then(|| q.to_owned())),
        None => (raw_target.to_owned(), None),
    };

    let mut content_length: usize = 0;
    let mut bearer_token: Option<String> = None;
    for line in lines {
        if let Some((name, value)) = line.split_once(':') {
            let name_lower = name.trim().to_ascii_lowercase();
            let val = value.trim();
            if name_lower == "content-length" {
                content_length = val.parse().unwrap_or(0);
            } else if name_lower == "authorization" {
                if let Some(tok) = val
                    .strip_prefix("Bearer ")
                    .or_else(|| val.strip_prefix("bearer "))
                {
                    bearer_token = Some(tok.trim().to_owned());
                }
            }
        }
    }

    if content_length > MAX_BRIDGE_REQUEST_BYTES {
        write_http(&mut stream, 413, "Payload Too Large", b"").await?;
        return Ok(());
    }

    // 2. Read remaining body bytes.
    let body_start = header_end + 4;
    while buf.len().saturating_sub(body_start) < content_length {
        let n = stream.read(&mut tmp).await?;
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&tmp[..n]);
    }
    let body_end = (body_start + content_length).min(buf.len());
    let body = &buf[body_start..body_end];

    // 3. Route `POST /api/mcp/<agent_id>`.
    if method != "POST" {
        write_http(&mut stream, 405, "Method Not Allowed", b"").await?;
        return Ok(());
    }
    let Some(agent_id) = path
        .strip_prefix("/api/mcp/")
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.contains('/'))
    else {
        write_http(&mut stream, 404, "Not Found", b"").await?;
        return Ok(());
    };

    let payload: Value = match serde_json::from_slice(body) {
        Ok(v) => v,
        Err(_) => {
            let err =
                br#"{"jsonrpc":"2.0","id":null,"error":{"code":-32700,"message":"invalid JSON"}}"#;
            write_http(&mut stream, 400, "Bad Request", err).await?;
            return Ok(());
        }
    };

    let ctx = McpBridgeContext::from_query_str(query_opt.as_deref());
    match runtime
        .handle_mcp_bridge_request_with_context(agent_id, bearer_token.as_deref(), &payload, &ctx)
        .await
    {
        McpBridgeResponse::Unauthorized(v) => {
            let bytes = serde_json::to_vec(&v).unwrap_or_default();
            write_http(&mut stream, 401, "Unauthorized", &bytes).await?;
        }
        McpBridgeResponse::NotFound(v) => {
            let bytes = serde_json::to_vec(&v).unwrap_or_default();
            write_http(&mut stream, 404, "Not Found", &bytes).await?;
        }
        McpBridgeResponse::Accepted => {
            write_http(&mut stream, 202, "Accepted", b"").await?;
        }
        McpBridgeResponse::Ok(v) => {
            let bytes = serde_json::to_vec(&v).unwrap_or_default();
            write_http(&mut stream, 200, "OK", &bytes).await?;
        }
    }
    Ok(())
}

fn find_header_end(buf: &[u8]) -> Option<usize> {
    buf.windows(4).position(|w| w == b"\r\n\r\n")
}

async fn write_http(
    stream: &mut TcpStream,
    status: u16,
    reason: &str,
    body: &[u8],
) -> std::io::Result<()> {
    let header = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    stream.write_all(header.as_bytes()).await?;
    if !body.is_empty() {
        stream.write_all(body).await?;
    }
    stream.flush().await
}

#[cfg(test)]
mod tests {
    use super::*;
    use astmora_core::{
        capability::CapabilityRegistry,
        domain::{AgentStore, ArchiveStore, DataPaths, HubTaskStore, SessionStore, HUB_AGENT_ID},
        llm::{AcpRuntime, CompletionRequest, CompletionResponse, EventSink, LlmClient, LlmError},
        memory::MemoryStore,
        runtime::CompactPolicy,
    };
    use async_trait::async_trait;
    use serde_json::json;
    use std::sync::Arc;
    use tempfile::tempdir;
    use tokio::sync::watch;

    struct DummyLlm;
    #[async_trait]
    impl LlmClient for DummyLlm {
        async fn complete(
            &self,
            _req: CompletionRequest,
            _events: Option<EventSink>,
            _cancel: Option<&mut watch::Receiver<bool>>,
        ) -> Result<CompletionResponse, LlmError> {
            Ok(CompletionResponse::default())
        }
    }

    #[tokio::test]
    async fn loopback_mcp_bridge_handles_auth_tools_list_and_memory_roundtrip() {
        let tmp = tempdir().unwrap();
        let paths = DataPaths::from_data_dir(tmp.path().join(".data"));
        let agents = AgentStore::new(paths.clone());
        agents.ensure_hub_bootstrapped().unwrap();
        let sessions = SessionStore::new(paths.clone());
        sessions.load_or_create_main(HUB_AGENT_ID).await.unwrap();
        let archive = ArchiveStore::open(paths.db_path()).unwrap();
        let memory = MemoryStore::open(paths.clone()).unwrap();
        let tasks = HubTaskStore::open(paths.clone()).unwrap();
        let caps = CapabilityRegistry::new(tmp.path().join("caps"));

        let runtime = Runtime::with_custom_client(
            Arc::new(DummyLlm),
            AcpRuntime::default(),
            "mock",
            agents,
            sessions,
            archive,
            memory,
            tasks,
            caps,
            CompactPolicy::default(),
            tmp.path(),
        );

        let handle = start_loopback_mcp_bridge(runtime.clone())
            .await
            .expect("loopback bridge started");
        let (base_url, token) = runtime.mcp_bridge_config().expect("bridge configured");
        let url = format!("{base_url}/api/mcp/{HUB_AGENT_ID}");
        let http = reqwest::Client::new();

        // 1. Unauthorized token returns 401
        let unauth = http
            .post(&url)
            .bearer_auth("wrong-token")
            .json(&json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"}))
            .send()
            .await
            .unwrap();
        assert_eq!(unauth.status(), 401);

        // 2. Authorized tools/list returns core bridge tools
        let ok_list = http
            .post(&url)
            .bearer_auth(&token)
            .json(&json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"}))
            .send()
            .await
            .unwrap();
        assert_eq!(ok_list.status(), 200);
        let list_body: Value = ok_list.json().await.unwrap();
        let names: Vec<&str> = list_body["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|t| t["name"].as_str())
            .collect();
        assert_eq!(
            names,
            vec![
                "memory_recall",
                "memory_write",
                "schedule",
                "mcp_call",
            ]
        );

        // 3. Write & recall over real loopback HTTP!
        let write_resp = http
            .post(&url)
            .bearer_auth(&token)
            .json(&json!({
                "jsonrpc": "2.0",
                "id": 3,
                "method": "tools/call",
                "params": {
                    "name": "memory_write",
                    "arguments": { "kind": "fact", "content": "LOOPBACK_BRIDGE_FACT_888" }
                }
            }))
            .send()
            .await
            .unwrap();
        assert_eq!(write_resp.status(), 200);

        let recall_resp = http
            .post(&url)
            .bearer_auth(&token)
            .json(&json!({
                "jsonrpc": "2.0",
                "id": 4,
                "method": "tools/call",
                "params": {
                    "name": "memory_recall",
                    "arguments": { "query": "LOOPBACK_BRIDGE_FACT_888" }
                }
            }))
            .send()
            .await
            .unwrap();
        let recall_json: Value = recall_resp.json().await.unwrap();
        let text = recall_json["result"]["content"][0]["text"]
            .as_str()
            .unwrap();
        assert!(
            text.contains("LOOPBACK_BRIDGE_FACT_888"),
            "recall text: {text}"
        );

        // 4. Query parameters (`?session=...&hands=local&ro=1`) are preserved over loopback HTTP.
        let ro_url = format!("{url}?session=main&hands=local&ro=1");
        let ro_write = http
            .post(&ro_url)
            .bearer_auth(&token)
            .json(&json!({
                "jsonrpc": "2.0",
                "id": 5,
                "method": "tools/call",
                "params": {
                    "name": "write",
                    "arguments": { "path": "nope.txt", "content": "blocked" }
                }
            }))
            .send()
            .await
            .unwrap();
        assert_eq!(ro_write.status(), 200);
        let ro_write_json: Value = ro_write.json().await.unwrap();
        assert_eq!(ro_write_json["result"]["isError"], true, "{ro_write_json}");

        handle.abort();
    }
}
