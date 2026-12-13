use std::time::Duration;

use axum::{
    extract::{Query, State},
    http::{HeaderMap, StatusCode},
    response::IntoResponse,
    Json,
};
use serde::Deserialize;
use serde_json::{json, Value};

use astmora_core::{
    memory::{MemoryKind, MemoryScope, MemoryTier, MemoryWriteOptions},
    runtime::{
        mcp_bridge::MCP_PROTOCOL_VERSION, KnowledgeSearchRequest, KnowledgeSectionRequest,
        KnowledgeTreeRequest, MemoryScopeContext,
    },
};

use super::{experiences::ExperienceRecallQuery, router::MemoryServerState};

#[derive(Debug, Default, Deserialize)]
pub struct LibraryMcpQuery {
    #[serde(default)]
    pub ro: Option<String>,
    #[serde(default)]
    pub read_only: Option<String>,
    #[serde(default)]
    pub project: Option<String>,
    #[serde(default)]
    pub scope: Option<String>,
}

impl LibraryMcpQuery {
    fn is_read_only(&self) -> bool {
        self.ro
            .as_deref()
            .or(self.read_only.as_deref())
            .map(|v| v.trim().to_ascii_lowercase())
            .is_some_and(|v| matches!(v.as_str(), "1" | "true" | "yes"))
    }

    fn default_project(&self) -> Option<String> {
        self.project
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
    }

    fn default_scope(&self) -> Option<String> {
        self.scope
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
    }

    fn scope_context(&self) -> MemoryScopeContext {
        if let Some(proj) = self.default_project() {
            MemoryScopeContext {
                agent_id: "external-mcp".to_owned(),
                is_hub: false,
                workspace: Some(format!("projects/{proj}")),
                owned_projects: vec![proj],
                skills: Vec::new(),
                device_id: None,
                session_id: "library-mcp".to_owned(),
            }
        } else {
            MemoryScopeContext {
                agent_id: "external-mcp".to_owned(),
                is_hub: true,
                workspace: None,
                owned_projects: Vec::new(),
                skills: Vec::new(),
                device_id: None,
                session_id: "library-mcp".to_owned(),
            }
        }
    }
}

fn check_mcp_bearer(state: &MemoryServerState, headers: &HeaderMap) -> bool {
    let Some(expected) = state.auth_token.as_deref().filter(|s| !s.is_empty()) else {
        return true;
    };
    headers
        .get(axum::http::header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| {
            v.strip_prefix("Bearer ")
                .or_else(|| v.strip_prefix("bearer "))
        })
        .map(str::trim)
        .is_some_and(|tok| crate::files_ext::store::constant_time_str_eq(tok, expected))
}

/// Advertised tools for the Zero-Trust standalone Library MCP Server (`POST /api/library/mcp`).
/// Strictly Data-Plane Only (`Data != Code`): zero shell, zero plugin execution, zero host file access.
pub fn library_mcp_tool_definitions(read_only: bool) -> Vec<Value> {
    let mut tools = vec![
        json!({
            "name": "kb_tree",
            "description": "Browse Astmora Knowledge Base collections and hierarchical directory tree with compact L0/L1 summaries before opening full L2 sections.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "collection_id": { "type": "string", "description": "Optional collection ID filter." },
                    "path_prefix": { "type": "string", "description": "Optional subdirectory path prefix (e.g. 'projects/acme/')." },
                    "depth": { "type": "integer", "minimum": 1, "maximum": 6, "description": "Max directory expansion depth (default 2)." },
                    "include_docs": { "type": "boolean", "description": "Include per-doc L0/L1 entries (default true)." }
                }
            }
        }),
        json!({
            "name": "kb_search",
            "description": "Hybrid FTS5 + dense vector search across Astmora Knowledge Base documents with optional directory `path_prefix` scoping, section citations, and memory caveats.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "query": { "type": "string", "description": "Search query." },
                    "collection_id": { "type": "string", "description": "Optional KB collection filter." },
                    "path_prefix": { "type": "string", "description": "Optional directory/file path prefix to scope search to a subtree." },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 20 }
                },
                "required": ["query"]
            }
        }),
        json!({
            "name": "kb_read_section",
            "description": "Read a specific Knowledge Base document section (or Table of Contents) by `doc_id` and `section_id` or `heading_query`.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "doc_id": { "type": "string" },
                    "section_id": { "type": "string" },
                    "heading_query": { "type": "string" }
                },
                "required": ["doc_id"]
            }
        }),
        json!({
            "name": "memory_recall",
            "description": "Hybrid FTS5 + dense vector recall over Astmora's unified Markdown-SSOT Core Memory (preferences, decisions, rules, procedures).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "query": { "type": "string", "description": "Recall query." },
                    "scope": { "type": "string", "description": "Optional scope filter (e.g. 'user', 'domain:my-proj')." },
                    "include_historical": { "type": "boolean", "description": "Include superseded/historical records (default false)." },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 25 }
                },
                "required": ["query"]
            }
        }),
        json!({
            "name": "experience_recall",
            "description": "Multi-dimensional, specificity-boosted recall of verified engineering pitfalls, debug guides, and playbooks.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "query": { "type": "string", "description": "Symptom, error message, or task description." },
                    "project": { "type": "string", "description": "Optional project slug (e.g. 'astmora')." },
                    "skills": { "type": "array", "items": { "type": "string" }, "description": "Optional active skill names." },
                    "kinds": { "type": "array", "items": { "type": "string" }, "description": "Optional card kinds (pitfall/debug/playbook/tuning)." },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 12 }
                },
                "required": ["query"]
            }
        }),
    ];

    if !read_only {
        tools.push(json!({
            "name": "memory_write",
            "description": "Persist a curated durable fact, preference, rule, or decision into Astmora's Markdown-SSOT Core Memory with vector indexing.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "content": { "type": "string", "description": "Concise durable memory statement." },
                    "scope": { "type": "string", "description": "Target scope (default 'user', or 'domain:<project>')." },
                    "kind": { "type": "string", "description": "Memory kind: fact | rule | todo (aliases: preference -> fact, procedure -> rule)." },
                    "tier": { "type": "string", "enum": ["hot", "archive"], "default": "archive", "description": "Memory tier: 'hot' (always injected in prompt) or 'archive' (recalled semantically on demand; default 'archive')." },
                    "pinned": { "type": "boolean", "description": "Pin in core memory block (default false)." },
                    "tags": { "type": "array", "items": { "type": "string" } },
                    "supersede_id": { "type": "string", "description": "Optional existing memory ID to supersede cleanly." }
                },
                "required": ["content"]
            }
        }));
    }

    tools
}

/// Zero-Trust Standalone Library MCP JSON-RPC 2.0 endpoint (`POST /api/library/mcp`).
/// Allows external coding agents (Claude Code, Codex, Cursor, OpenCode, Antigravity) to mount
/// Astmora's unified KB + Memory + Experiences brain directly with zero privileged execution tools.
pub async fn handle_library_mcp(
    State(state): State<MemoryServerState>,
    Query(query): Query<LibraryMcpQuery>,
    headers: HeaderMap,
    Json(payload): Json<Value>,
) -> impl IntoResponse {
    let req_id = payload.get("id").cloned();

    if !check_mcp_bearer(&state, &headers) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({
                "jsonrpc": "2.0",
                "id": req_id.unwrap_or(Value::Null),
                "error": { "code": -32001, "message": "unauthorized: invalid or missing bearer token" }
            })),
        )
            .into_response();
    }

    let method = payload
        .get("method")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim();
    if method.is_empty() {
        return (
            StatusCode::OK,
            Json(json!({
                "jsonrpc": "2.0",
                "id": req_id.unwrap_or(Value::Null),
                "error": { "code": -32600, "message": "invalid request: missing method" }
            })),
        )
            .into_response();
    }

    // MCP notifications carry no `id` and expect HTTP 202 Accepted.
    if method.starts_with("notifications/") || req_id.is_none() {
        return StatusCode::ACCEPTED.into_response();
    }
    let req_id = req_id.unwrap_or(Value::Null);
    let read_only = query.is_read_only();

    let response = match method {
        "initialize" => json!({
            "jsonrpc": "2.0",
            "id": req_id,
            "result": {
                "protocolVersion": MCP_PROTOCOL_VERSION,
                "capabilities": {
                    "tools": { "listChanged": false }
                },
                "serverInfo": {
                    "name": "astmora-library-mcp",
                    "version": env!("CARGO_PKG_VERSION"),
                }
            }
        }),
        "ping" => json!({
            "jsonrpc": "2.0",
            "id": req_id,
            "result": {}
        }),
        "tools/list" => json!({
            "jsonrpc": "2.0",
            "id": req_id,
            "result": {
                "tools": library_mcp_tool_definitions(read_only)
            }
        }),
        "tools/call" => {
            let params = payload.get("params").cloned().unwrap_or_else(|| json!({}));
            let tool_name = params
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim();
            let arguments = params
                .get("arguments")
                .cloned()
                .unwrap_or_else(|| json!({}));

            if tool_name.is_empty() {
                json!({
                    "jsonrpc": "2.0",
                    "id": req_id,
                    "error": { "code": -32602, "message": "missing required params.name" }
                })
            } else {
                match execute_library_mcp_tool(&state, &query, read_only, tool_name, &arguments)
                    .await
                {
                    Ok((ok, body)) => {
                        let text = serde_json::to_string_pretty(&body)
                            .unwrap_or_else(|_| body.to_string());
                        json!({
                            "jsonrpc": "2.0",
                            "id": req_id,
                            "result": {
                                "content": [{ "type": "text", "text": text }],
                                "isError": !ok,
                            }
                        })
                    }
                    Err((code, msg)) => json!({
                        "jsonrpc": "2.0",
                        "id": req_id,
                        "error": { "code": code, "message": msg }
                    }),
                }
            }
        }
        other => json!({
            "jsonrpc": "2.0",
            "id": req_id,
            "error": { "code": -32601, "message": format!("method not found: {other}") }
        }),
    };

    (StatusCode::OK, Json(response)).into_response()
}

async fn execute_library_mcp_tool(
    state: &MemoryServerState,
    query: &LibraryMcpQuery,
    read_only: bool,
    tool_name: &str,
    args: &Value,
) -> Result<(bool, Value), (i64, String)> {
    let scope_ctx = query.scope_context();
    match tool_name {
        "kb_tree" => {
            let req = KnowledgeTreeRequest {
                scope: scope_ctx,
                collection_id: args
                    .get("collection_id")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToOwned::to_owned),
                path_prefix: args
                    .get("path_prefix")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToOwned::to_owned),
                depth: args
                    .get("depth")
                    .and_then(Value::as_u64)
                    .unwrap_or(2)
                    .clamp(1, 6) as usize,
                include_docs: args
                    .get("include_docs")
                    .and_then(Value::as_bool)
                    .unwrap_or(true),
            };
            match state.store.browse_kb_tree(&req) {
                Ok(tree) => Ok((true, json!({ "ok": true, "tree": tree }))),
                Err(e) => Ok((false, json!({ "ok": false, "error": e }))),
            }
        }
        "kb_search" => {
            let q = args
                .get("query")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_owned();
            if q.is_empty() {
                return Ok((false, json!({ "ok": false, "error": "missing required parameter: query" })));
            }
            let req = KnowledgeSearchRequest {
                scope: scope_ctx,
                query: q.clone(),
                collection_id: args
                    .get("collection_id")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToOwned::to_owned),
                path_prefix: args
                    .get("path_prefix")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToOwned::to_owned),
                limit: args
                    .get("limit")
                    .and_then(Value::as_u64)
                    .unwrap_or(6)
                    .clamp(1, 20) as usize,
            };
            match state.store.search_kb(&req).await {
                Ok(hits) => Ok((true, json!({ "ok": true, "query": q, "hits": hits }))),
                Err(e) => Ok((false, json!({ "ok": false, "error": e }))),
            }
        }
        "kb_read_section" => {
            let doc_id = args
                .get("doc_id")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_owned();
            if doc_id.is_empty() {
                return Ok((false, json!({ "ok": false, "error": "missing required parameter: doc_id" })));
            }
            let req = KnowledgeSectionRequest {
                doc_id,
                section_id: args
                    .get("section_id")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToOwned::to_owned),
                heading_query: args
                    .get("heading_query")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToOwned::to_owned),
            };
            match state.store.read_kb_section(&req) {
                Ok(section) => Ok((true, json!({ "ok": true, "section": section }))),
                Err(e) => Ok((false, json!({ "ok": false, "error": e }))),
            }
        }
        "memory_recall" => {
            let q = args
                .get("query")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_owned();
            if q.is_empty() {
                return Ok((false, json!({ "ok": false, "error": "missing required parameter: query" })));
            }
            let scope_opt = args
                .get("scope")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned)
                .or_else(|| query.default_scope());
            let scopes = scope_opt.map(|s| vec![s]);
            let include_historical = args
                .get("include_historical")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let limit = args
                .get("limit")
                .and_then(Value::as_u64)
                .unwrap_or(8)
                .clamp(1, 25) as usize;
            let qvec = if state.core_embedder.is_enabled() {
                state
                    .core_embedder
                    .embed_query_with_timeout(&q, Duration::from_millis(1200))
                    .await
            } else {
                None
            };
            let model_key = state.core_embedder.model_key().to_owned();
            let qvec_ref = qvec.as_deref().map(|v| (model_key.as_str(), v));
            let retrieval_mode = if qvec_ref.is_some() {
                "hybrid_rrf"
            } else {
                "fts5"
            };
            match state.core_memory.recall_hybrid(
                &q,
                qvec_ref,
                scopes.as_deref(),
                include_historical,
                limit,
            ) {
                Ok(records) => Ok((
                    true,
                    json!({
                        "ok": true,
                        "retrieval_mode": retrieval_mode,
                        "records": records,
                    }),
                )),
                Err(e) => Ok((false, json!({ "ok": false, "error": e.to_string() }))),
            }
        }
        "memory_write" => {
            if read_only {
                return Ok((
                    false,
                    json!({ "ok": false, "error": "`memory_write` denied: Library MCP endpoint is in read-only mode" }),
                ));
            }
            let content = args
                .get("content")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim();
            if content.is_empty() {
                return Ok((false, json!({ "ok": false, "error": "missing required parameter: content" })));
            }
            let scope_str = args
                .get("scope")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned)
                .or_else(|| query.default_scope())
                .or_else(|| query.default_project().map(|p| format!("domain:{p}")))
                .unwrap_or_else(|| "user".to_owned());
            let scope = match MemoryScope::parse(&scope_str) {
                Ok(s) => s,
                Err(e) => return Ok((false, json!({ "ok": false, "error": e.to_string() }))),
            };
            let kind = MemoryKind::parse(args.get("kind").and_then(Value::as_str).unwrap_or("fact"));
            let tier = MemoryTier::parse(
                args.get("tier")
                    .and_then(Value::as_str)
                    .unwrap_or("archive"),
            );
            let tags: Vec<String> = args
                .get("tags")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(ToOwned::to_owned)
                        .collect()
                })
                .unwrap_or_default();
            let opts = MemoryWriteOptions {
                pinned: args.get("pinned").and_then(Value::as_bool),
                supersede_id: args
                    .get("supersede_id")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToOwned::to_owned),
                origin: Some("mcp".to_owned()),
                tags: (!tags.is_empty()).then_some(tags),
                ..Default::default()
            };
            match state
                .core_memory
                .write_memory_with_options(&scope, kind, content, tier, opts)
            {
                Ok((record, action, superseded_id)) => {
                    if (action == "ADD" || action == "SUPERSEDE")
                        && state.core_embedder.is_enabled()
                    {
                        let model_key = state.core_embedder.model_key().to_owned();
                        if let Some(vec) = state
                            .core_embedder
                            .embed_text_with_timeout(&record.content, Duration::from_millis(600))
                            .await
                        {
                            let _ = state
                                .core_memory
                                .upsert_vector(&record.id, &model_key, &vec);
                        }
                    }
                    let _ = state.core_memory.materialize_vault();
                    Ok((
                        true,
                        json!({
                            "ok": true,
                            "action": action,
                            "superseded_id": superseded_id,
                            "record": record,
                        }),
                    ))
                }
                Err(e) => Ok((false, json!({ "ok": false, "error": e.to_string() }))),
            }
        }
        "experience_recall" => {
            let q = args
                .get("query")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_owned();
            if q.is_empty() {
                return Ok((false, json!({ "ok": false, "error": "missing required parameter: query" })));
            }
            let str_list = |key: &str| -> Vec<String> {
                args.get(key)
                    .and_then(Value::as_array)
                    .map(|arr| {
                        arr.iter()
                            .filter_map(Value::as_str)
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .map(ToOwned::to_owned)
                            .collect()
                    })
                    .unwrap_or_default()
            };
            let req = ExperienceRecallQuery {
                query: q.clone(),
                project: args
                    .get("project")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToOwned::to_owned)
                    .or_else(|| query.default_project()),
                skills: str_list("skills"),
                kinds: str_list("kinds"),
                limit: args
                    .get("limit")
                    .and_then(Value::as_u64)
                    .unwrap_or(5)
                    .clamp(1, 12) as usize,
                record_hits: true,
                embed_timeout_ms: Some(1000),
                ..Default::default()
            };
            match state.experiences.recall(&req).await {
                Ok(hits) => Ok((true, json!({ "ok": true, "query": q, "hits": hits }))),
                Err(e) => Ok((false, json!({ "ok": false, "error": e }))),
            }
        }
        other => Err((
            -32602,
            format!(
                "tool `{other}` is not exposed on astmora-library-mcp (data-plane tools only)"
            ),
        )),
    }
}
