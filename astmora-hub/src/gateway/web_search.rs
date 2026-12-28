//! Native multi-plan web search endpoint (`POST /v1/web_search` & `GET /v1/web_search/providers`).
//!
//! Automatically reuses the GLM (`bigmodel.cn`) and MiniMax (`minimaxi.com` / `minimax.io`)
//! Coding Plan / API upstreams already configured in `astmora-router`'s `config.yaml`,
//! protected by the same multi-tenant client API keys & quota enforcement as `/v1/chat/completions`,
//! with automatic priority failover across accounts/vendors and zero upstream key exposure.

use std::time::{Duration, Instant};

use axum::{
    extract::State,
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use reqwest::header::{ACCEPT, AUTHORIZATION};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::gateway::{config::Upstream, state::GatewayState, store::UsageRecord};

const SEARCH_TIMEOUT_SECS: u64 = 25;
const MAX_SEARCH_LIMIT: usize = 20;
const DEFAULT_SEARCH_LIMIT: usize = 8;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SearchUpstreamKind {
    MiniMax { host: String },
    Glm { host: String },
}

impl SearchUpstreamKind {
    pub fn kind_name(&self) -> &'static str {
        match self {
            Self::MiniMax { .. } => "minimax",
            Self::Glm { .. } => "glm",
        }
    }
}

#[derive(Clone, Debug)]
pub struct SearchCandidate {
    pub upstream_name: String,
    pub priority: u32,
    pub kind: SearchUpstreamKind,
    pub api_key: String,
}

#[derive(Debug, Deserialize)]
pub struct WebSearchRequest {
    pub query: String,
    #[serde(default)]
    pub limit: Option<usize>,
    /// Optional filter: `"auto"` (default) | `"minimax"` | `"glm"`.
    #[serde(default)]
    pub provider: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct WebSearchHit {
    pub title: String,
    pub url: String,
    pub snippet: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub date: Option<String>,
}

fn client_api_key(headers: &HeaderMap) -> Option<&str> {
    headers
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .or_else(|| headers.get("x-api-key").and_then(|v| v.to_str().ok()))
}

/// Inspect an `Upstream`'s configured URLs and classify whether it backs MiniMax or GLM search.
pub fn classify_search_upstream(u: &Upstream) -> Option<SearchUpstreamKind> {
    if u.api_key.trim().is_empty() {
        return None;
    }
    let urls = [
        u.base_url.as_str(),
        u.generic_url.as_str(),
        u.responses_url.as_str(),
        u.anthropic_url.as_str(),
    ];
    for raw in urls {
        let low = raw.trim().to_ascii_lowercase();
        if low.is_empty() {
            continue;
        }
        if low.contains("minimaxi.com") {
            return Some(SearchUpstreamKind::MiniMax {
                host: "https://api.minimaxi.com".to_owned(),
            });
        }
        if low.contains("minimax.io") {
            return Some(SearchUpstreamKind::MiniMax {
                host: "https://api.minimax.io".to_owned(),
            });
        }
        if low.contains("bigmodel.cn") {
            return Some(SearchUpstreamKind::Glm {
                host: "https://open.bigmodel.cn".to_owned(),
            });
        }
    }
    None
}

/// Discover all search-capable upstreams sorted by configured `priority` (lower = higher priority).
pub fn discover_search_candidates(upstreams: &[Upstream]) -> Vec<SearchCandidate> {
    let mut indexed: Vec<(usize, SearchCandidate)> = upstreams
        .iter()
        .enumerate()
        .filter_map(|(idx, u)| {
            if !u.enabled {
                return None;
            }
            let kind = classify_search_upstream(u)?;
            Some((
                idx,
                SearchCandidate {
                    upstream_name: u.name.clone(),
                    priority: u.priority,
                    kind,
                    api_key: u.api_key.trim().to_owned(),
                },
            ))
        })
        .collect();
    indexed.sort_by_key(|(idx, c)| (c.priority, *idx));
    indexed.into_iter().map(|(_, c)| c).collect()
}

/// `GET /v1/web_search/providers` — list masked search-capable upstreams (requires client API key).
pub async fn list_providers(State(app): State<GatewayState>, headers: HeaderMap) -> Response {
    let Some(key) = client_api_key(&headers) else {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({ "ok": false, "error": "invalid or missing api key" })),
        )
            .into_response();
    };
    if app.store.verify(key).is_none() {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({ "ok": false, "error": "invalid or missing api key" })),
        )
            .into_response();
    }

    let upstreams = app.cfg.read().unwrap().upstreams.clone();
    let candidates = discover_search_candidates(&upstreams);
    let providers: Vec<Value> = candidates
        .iter()
        .map(|c| {
            json!({
                "upstream": c.upstream_name,
                "kind": c.kind.kind_name(),
                "priority": c.priority,
            })
        })
        .collect();
    Json(json!({
        "ok": true,
        "count": providers.len(),
        "providers": providers,
    }))
    .into_response()
}

/// `POST /v1/web_search` — execute web search via configured MiniMax/GLM Coding Plan upstreams
/// with automatic failover across accounts and vendors.
pub async fn handle_search(
    State(app): State<GatewayState>,
    headers: HeaderMap,
    Json(req): Json<WebSearchRequest>,
) -> Response {
    let Some(auth) = client_api_key(&headers).and_then(|k| app.store.verify(k)) else {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({ "ok": false, "error": "invalid or missing api key" })),
        )
            .into_response();
    };
    if auth.credits_depleted {
        return (
            StatusCode::PAYMENT_REQUIRED,
            Json(json!({ "ok": false, "error": "insufficient credits on your Astmora account" })),
        )
            .into_response();
    }
    if let (Some(ref hook), Some(ref aid)) = (&app.billing_hook, &auth.external_account_id) {
        if let Ok(false) = hook.check_account_credits_allowed(aid).await {
            let _ = app.store.set_account_key_depleted(aid, true);
            return (
                StatusCode::PAYMENT_REQUIRED,
                Json(json!({ "ok": false, "error": "insufficient credits on your Astmora account" })),
            )
                .into_response();
        }
    }
    if !app.store.check_quota(
        auth.key_id,
        auth.daily_limit,
        auth.monthly_limit,
        auth.daily_token_limit,
        auth.monthly_token_limit,
    ) {
        return (
            StatusCode::TOO_MANY_REQUESTS,
            Json(json!({ "ok": false, "error": "quota exceeded for this key" })),
        )
            .into_response();
    }

    let query = req.query.trim();
    if query.is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "error": "query must not be empty" })),
        )
            .into_response();
    }
    let limit = req
        .limit
        .unwrap_or(DEFAULT_SEARCH_LIMIT)
        .clamp(1, MAX_SEARCH_LIMIT);
    let provider_filter = req
        .provider
        .as_deref()
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty() && s != "auto");

    let upstreams = app.cfg.read().unwrap().upstreams.clone();
    let mut candidates = discover_search_candidates(&upstreams);
    if let Some(ref wanted) = provider_filter {
        candidates.retain(|c| c.kind.kind_name() == wanted);
    }

    if candidates.is_empty() {
        let msg = match provider_filter {
            Some(p) => {
                format!("no enabled `{p}` upstream configured in astmora-router for web_search")
            }
            None => {
                "no MiniMax or GLM upstream configured in astmora-router for web_search".to_owned()
            }
        };
        let _ = app.store.record_usage(UsageRecord {
            key_id: auth.key_id,
            model: "web_search",
            upstream: "-",
            path: "/v1/web_search",
            status: Some(503),
            latency_ms: 0,
            failover_from: None,
            error: Some(&msg),
        });
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({ "ok": false, "error": msg })),
        )
            .into_response();
    }

    let start = Instant::now();
    let outcome = execute_candidate_chain(&app.client, &candidates, query, limit).await;
    let latency_ms = start.elapsed().as_millis() as u64;

    match outcome {
        Ok((winner_upstream, winner_kind, hits, attempted, failover_from)) => {
            if let Some(usage_id) = app.store.record_usage(UsageRecord {
                key_id: auth.key_id,
                model: "web_search",
                upstream: &winner_upstream,
                path: "/v1/web_search",
                status: Some(200),
                latency_ms,
                failover_from: failover_from.as_deref(),
                error: None,
            }) {
                let search_credits = app.cfg.read().unwrap().pricing.web_search_credits;
                if search_credits > 0 {
                    app.store.set_credits_cost(usage_id, search_credits);
                    if let Some(account_id) = auth.external_account_id.clone() {
                        crate::gateway::pricing::spawn_settle_consumption(
                            app.clone(),
                            crate::gateway::pricing::CreditSettleEvent {
                                account_id,
                                ref_id: format!("router_usage:{usage_id}"),
                                model: "web_search".to_owned(),
                                input_tokens: 0,
                                cached_input_tokens: 0,
                                cache_creation_tokens: 0,
                                output_tokens: 0,
                                credits: search_credits,
                            },
                        );
                    }
                }
            }
            Json(json!({
                "ok": true,
                "query": query,
                "provider": winner_kind,
                "upstream": winner_upstream,
                "results": hits,
                "attempted": attempted,
                "latency_ms": latency_ms,
            }))
            .into_response()
        }
        Err((attempted, errors)) => {
            let err_summary = errors.join("; ");
            let _ = app.store.record_usage(UsageRecord {
                key_id: auth.key_id,
                model: "web_search",
                upstream: attempted.last().map(String::as_str).unwrap_or("-"),
                path: "/v1/web_search",
                status: Some(502),
                latency_ms,
                failover_from: if attempted.len() > 1 {
                    Some(attempted[0].as_str())
                } else {
                    None
                },
                error: Some(&err_summary),
            });
            (
                StatusCode::BAD_GATEWAY,
                Json(json!({
                    "ok": false,
                    "error": format!("all search upstreams failed: {err_summary}"),
                    "attempted": attempted,
                })),
            )
                .into_response()
        }
    }
}

async fn execute_candidate_chain(
    client: &reqwest::Client,
    candidates: &[SearchCandidate],
    query: &str,
    limit: usize,
) -> Result<
    (
        String,
        &'static str,
        Vec<WebSearchHit>,
        Vec<String>,
        Option<String>,
    ),
    (Vec<String>, Vec<String>),
> {
    let mut attempted = Vec::new();
    let mut errors = Vec::new();

    for cand in candidates {
        let label = format!("{}({})", cand.upstream_name, cand.kind.kind_name());
        attempted.push(label.clone());
        let res = match &cand.kind {
            SearchUpstreamKind::MiniMax { host } => {
                call_minimax_search(client, host, &cand.api_key, query, limit).await
            }
            SearchUpstreamKind::Glm { host } => {
                call_glm_search(client, host, &cand.api_key, query, limit).await
            }
        };
        match res {
            Ok(hits) if !hits.is_empty() => {
                let failover_from = if attempted.len() > 1 {
                    Some(candidates[0].upstream_name.clone())
                } else {
                    None
                };
                return Ok((
                    cand.upstream_name.clone(),
                    cand.kind.kind_name(),
                    hits,
                    attempted,
                    failover_from,
                ));
            }
            Ok(_) => errors.push(format!("{label}: 0 results")),
            Err(e) => errors.push(format!("{label}: {e}")),
        }
    }

    Err((attempted, errors))
}

async fn call_minimax_search(
    client: &reqwest::Client,
    host: &str,
    api_key: &str,
    query: &str,
    limit: usize,
) -> Result<Vec<WebSearchHit>, String> {
    let url = format!("{}/v1/coding_plan/search", host.trim_end_matches('/'));
    let resp = client
        .post(&url)
        .timeout(Duration::from_secs(SEARCH_TIMEOUT_SECS))
        .header(AUTHORIZATION, format!("Bearer {api_key}"))
        .json(&json!({ "q": query }))
        .send()
        .await
        .map_err(|e| format!("request failed: {e}"))?;
    let status = resp.status();
    let text = resp
        .text()
        .await
        .map_err(|e| format!("read body failed: {e}"))?;
    if !status.is_success() {
        return Err(format!(
            "HTTP {}: {}",
            status.as_u16(),
            text.chars().take(180).collect::<String>()
        ));
    }
    let v: Value = serde_json::from_str(&text).map_err(|e| format!("invalid JSON: {e}"))?;
    if let Some(code) = v.pointer("/base_resp/status_code").and_then(Value::as_i64) {
        if code != 0 {
            let msg = v
                .pointer("/base_resp/status_msg")
                .and_then(Value::as_str)
                .unwrap_or("unknown");
            return Err(format!("status_code={code}: {msg}"));
        }
    }
    Ok(parse_search_hits(&v, limit))
}

async fn call_glm_search(
    client: &reqwest::Client,
    host: &str,
    api_key: &str,
    query: &str,
    limit: usize,
) -> Result<Vec<WebSearchHit>, String> {
    let mcp_err = match call_glm_coding_plan_mcp(client, host, api_key, query, limit).await {
        Ok(hits) if !hits.is_empty() => return Ok(hits),
        Ok(_) => "mcp returned 0 results".to_owned(),
        Err(e) => e,
    };
    match call_glm_paas_search(client, host, api_key, query, limit).await {
        Ok(hits) if !hits.is_empty() => Ok(hits),
        Ok(_) => Err(format!("glm returned 0 results (mcp: {mcp_err})")),
        Err(paas_err) => Err(format!("mcp={mcp_err} | paas={paas_err}")),
    }
}

async fn call_glm_coding_plan_mcp(
    client: &reqwest::Client,
    host: &str,
    api_key: &str,
    query: &str,
    limit: usize,
) -> Result<Vec<WebSearchHit>, String> {
    let url = format!(
        "{}/api/mcp/web_search_prime/mcp",
        host.trim_end_matches('/')
    );
    let init_resp = client
        .post(&url)
        .timeout(Duration::from_secs(SEARCH_TIMEOUT_SECS))
        .header(AUTHORIZATION, format!("Bearer {api_key}"))
        .header(ACCEPT, "application/json, text/event-stream")
        .json(&json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": {
                "protocolVersion": "2025-03-26",
                "capabilities": {},
                "clientInfo": { "name": "astmora-router", "version": "0.1.0" }
            }
        }))
        .send()
        .await
        .map_err(|e| format!("init failed: {e}"))?;
    if !init_resp.status().is_success() {
        return Err(format!("init HTTP {}", init_resp.status().as_u16()));
    }
    let session_id = init_resp
        .headers()
        .get("mcp-session-id")
        .and_then(|v| v.to_str().ok())
        .map(ToOwned::to_owned);
    let _ = init_resp.bytes().await;

    // Send MCP initialized notification (best-effort; some servers require it before tools/list).
    let mut notif_req = client
        .post(&url)
        .timeout(Duration::from_secs(SEARCH_TIMEOUT_SECS))
        .header(AUTHORIZATION, format!("Bearer {api_key}"))
        .header(ACCEPT, "application/json, text/event-stream");
    if let Some(ref sid) = session_id {
        notif_req = notif_req.header("mcp-session-id", sid);
    }
    let _ = notif_req
        .json(&json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }))
        .send()
        .await;

    // Dynamically discover the exact MCP tool name & query parameter via `tools/list`.
    let mut tool_name = "webSearchPrime".to_owned();
    let mut query_param = "search_query".to_owned();
    let mut count_param: Option<String> = Some("count".to_owned());
    let mut list_req = client
        .post(&url)
        .timeout(Duration::from_secs(SEARCH_TIMEOUT_SECS))
        .header(AUTHORIZATION, format!("Bearer {api_key}"))
        .header(ACCEPT, "application/json, text/event-stream");
    if let Some(ref sid) = session_id {
        list_req = list_req.header("mcp-session-id", sid);
    }
    if let Ok(list_resp) = list_req
        .json(&json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list", "params": {} }))
        .send()
        .await
    {
        if list_resp.status().is_success() {
            if let Ok(raw_list) = list_resp.text().await {
                if let Some(list_rpc) = parse_json_or_sse(&raw_list) {
                    if let Some(tools) = list_rpc.pointer("/result/tools").and_then(Value::as_array)
                    {
                        if let Some(first) = tools.first() {
                            if let Some(name) = first.get("name").and_then(Value::as_str) {
                                tool_name = name.to_owned();
                            }
                            if let Some(props) = first
                                .pointer("/inputSchema/properties")
                                .and_then(Value::as_object)
                            {
                                for cand in ["search_query", "query", "q", "keyword"] {
                                    if props.contains_key(cand) {
                                        query_param = cand.to_owned();
                                        break;
                                    }
                                }
                                count_param = ["count", "limit", "num", "top_k", "max_results"]
                                    .iter()
                                    .find(|k| props.contains_key(**k))
                                    .map(|s| (*s).to_owned());
                            }
                        }
                    }
                }
            }
        }
    }

    let mut tool_args = serde_json::Map::new();
    tool_args.insert(query_param, json!(query));
    if let Some(cp) = count_param {
        tool_args.insert(cp, json!(limit));
    }

    let mut req = client
        .post(&url)
        .timeout(Duration::from_secs(SEARCH_TIMEOUT_SECS))
        .header(AUTHORIZATION, format!("Bearer {api_key}"))
        .header(ACCEPT, "application/json, text/event-stream");
    if let Some(sid) = session_id {
        req = req.header("mcp-session-id", sid);
    }
    let call_resp = req
        .json(&json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "tools/call",
            "params": {
                "name": tool_name,
                "arguments": Value::Object(tool_args)
            }
        }))
        .send()
        .await
        .map_err(|e| format!("tools/call failed: {e}"))?;
    if !call_resp.status().is_success() {
        return Err(format!("tools/call HTTP {}", call_resp.status().as_u16()));
    }
    let raw = call_resp
        .text()
        .await
        .map_err(|e| format!("read mcp body: {e}"))?;
    let rpc = parse_json_or_sse(&raw).ok_or_else(|| "unparseable MCP payload".to_owned())?;
    if let Some(err) = rpc.get("error") {
        return Err(format!("rpc error (tool={tool_name}): {err}"));
    }
    if let Some(arr) = rpc.pointer("/result/content").and_then(Value::as_array) {
        for item in arr {
            if let Some(text) = item.get("text").and_then(Value::as_str) {
                if let Ok(inner) = serde_json::from_str::<Value>(text) {
                    let hits = parse_search_hits(&inner, limit);
                    if !hits.is_empty() {
                        return Ok(hits);
                    }
                }
                // Handle double-encoded JSON string returned by some MCP tools.
                if let Ok(Value::String(unescaped)) = serde_json::from_str::<Value>(text) {
                    if let Ok(inner) = serde_json::from_str::<Value>(&unescaped) {
                        let hits = parse_search_hits(&inner, limit);
                        if !hits.is_empty() {
                            return Ok(hits);
                        }
                    }
                }
            }
        }
    }
    Ok(parse_search_hits(&rpc, limit))
}

async fn call_glm_paas_search(
    client: &reqwest::Client,
    host: &str,
    api_key: &str,
    query: &str,
    limit: usize,
) -> Result<Vec<WebSearchHit>, String> {
    let url = format!("{}/api/paas/v4/web_search", host.trim_end_matches('/'));
    let resp = client
        .post(&url)
        .timeout(Duration::from_secs(SEARCH_TIMEOUT_SECS))
        .header(AUTHORIZATION, format!("Bearer {api_key}"))
        .json(&json!({
            "search_query": query,
            "search_engine": "search_std",
            "count": limit
        }))
        .send()
        .await
        .map_err(|e| format!("request failed: {e}"))?;
    let status = resp.status();
    let text = resp
        .text()
        .await
        .map_err(|e| format!("read body failed: {e}"))?;
    if !status.is_success() {
        return Err(format!(
            "HTTP {}: {}",
            status.as_u16(),
            text.chars().take(180).collect::<String>()
        ));
    }
    let v: Value = serde_json::from_str(&text).map_err(|e| format!("invalid JSON: {e}"))?;
    Ok(parse_search_hits(&v, limit))
}

fn parse_json_or_sse(raw: &str) -> Option<Value> {
    let trimmed = raw.trim();
    if let Ok(v) = serde_json::from_str::<Value>(trimmed) {
        return Some(v);
    }
    let mut last = None;
    for line in trimmed.lines() {
        if let Some(data) = line.trim().strip_prefix("data:") {
            if let Ok(v) = serde_json::from_str::<Value>(data.trim()) {
                last = Some(v);
            }
        }
    }
    last
}

fn parse_search_hits(v: &Value, limit: usize) -> Vec<WebSearchHit> {
    let arr = v
        .as_array()
        .or_else(|| v.get("organic").and_then(Value::as_array))
        .or_else(|| v.get("search_result").and_then(Value::as_array))
        .or_else(|| v.get("results").and_then(Value::as_array))
        .or_else(|| v.pointer("/data/organic").and_then(Value::as_array))
        .or_else(|| v.pointer("/data/results").and_then(Value::as_array));
    let Some(items) = arr else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for item in items.iter().take(limit) {
        let url = item
            .get("link")
            .or_else(|| item.get("url"))
            .or_else(|| item.get("href"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();
        if url.is_empty() {
            continue;
        }
        let title = item
            .get("title")
            .or_else(|| item.get("name"))
            .and_then(Value::as_str)
            .unwrap_or(url)
            .trim();
        let snippet = item
            .get("snippet")
            .or_else(|| item.get("content"))
            .or_else(|| item.get("description"))
            .or_else(|| item.get("summary"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();
        let date = item
            .get("date")
            .or_else(|| item.get("publish_date"))
            .and_then(Value::as_str)
            .map(ToOwned::to_owned);
        out.push(WebSearchHit {
            title: title.to_owned(),
            url: url.to_owned(),
            snippet: snippet.chars().take(600).collect(),
            date,
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gateway::config::{AuthMode, HeaderProfile};
    use axum::routing::post;

    fn make_upstream(name: &str, base_url: &str, api_key: &str, priority: u32) -> Upstream {
        Upstream {
            name: name.into(),
            base_url: base_url.into(),
            generic_url: String::new(),
            responses_url: String::new(),
            anthropic_url: String::new(),
            api_key: api_key.into(),
            models: vec![],
            auth_mode: AuthMode::Bearer,
            protocol: None,
            models_path: None,
            priority,
            first_byte_timeout_ms: 15_000,
            cooldown_ms: 30_000,
            credential: None,
            credential_account: None,
            lock_models: false,
            exclusive: false,
            enabled: true,
            exclude_models: vec![],
            header_profile: HeaderProfile::None,
            quota: None,
        }
    }

    #[test]
    fn discovers_and_orders_minimax_and_glm_upstreams() {
        let upstreams = vec![
            make_upstream("other", "https://api.example.com/v1", "k0", 1),
            make_upstream(
                "glm-main",
                "https://open.bigmodel.cn/api/anthropic",
                "k-glm",
                2,
            ),
            make_upstream("minimax-cn", "https://api.minimaxi.com/v1", "k-mm", 1),
            make_upstream("minimax-nokey", "https://api.minimaxi.com/v1", "", 0),
        ];
        let cands = discover_search_candidates(&upstreams);
        assert_eq!(cands.len(), 2);
        assert_eq!(cands[0].upstream_name, "minimax-cn");
        assert_eq!(cands[0].kind.kind_name(), "minimax");
        assert_eq!(cands[1].upstream_name, "glm-main");
        assert_eq!(cands[1].kind.kind_name(), "glm");
    }

    #[tokio::test]
    async fn failover_from_rate_limited_minimax_to_glm_mcp() {
        let mock_app = axum::Router::new()
            .route(
                "/v1/coding_plan/search",
                post(|| async { (StatusCode::TOO_MANY_REQUESTS, Json(json!({ "error": "rate limit" }))) }),
            )
            .route(
                "/api/mcp/web_search_prime/mcp",
                post(|Json(body): Json<Value>| async move {
                    let method = body.get("method").and_then(Value::as_str).unwrap_or("");
                    if method == "initialize" {
                        return (
                            StatusCode::OK,
                            [("mcp-session-id", "sid-test-1")],
                            Json(json!({ "jsonrpc": "2.0", "id": 1, "result": {} })),
                        )
                            .into_response();
                    }
                    let payload = json!({
                        "search_result": [
                            {
                                "title": "Astmora Router Docs",
                                "link": "https://example.org/astmora-router",
                                "content": "Unified multi-provider gateway search"
                            }
                        ]
                    });
                    (
                        StatusCode::OK,
                        format!(
                            "event: message\ndata: {}\n\n",
                            json!({
                                "jsonrpc": "2.0",
                                "id": 2,
                                "result": { "content": [{ "type": "text", "text": payload.to_string() }] }
                            })
                        ),
                    )
                        .into_response()
                }),
            );

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let _ = axum::serve(listener, mock_app).await;
        });

        let base = format!("http://{addr}");
        let cands = vec![
            SearchCandidate {
                upstream_name: "minimax-cn".into(),
                priority: 1,
                kind: SearchUpstreamKind::MiniMax { host: base.clone() },
                api_key: "sk-cp-test".into(),
            },
            SearchCandidate {
                upstream_name: "glm-cn".into(),
                priority: 2,
                kind: SearchUpstreamKind::Glm { host: base },
                api_key: "zhipu-test".into(),
            },
        ];
        let client = reqwest::Client::new();
        let (winner, kind, hits, attempted, failover_from) =
            execute_candidate_chain(&client, &cands, "astmora router", 5)
                .await
                .expect("should failover to glm");
        assert_eq!(winner, "glm-cn");
        assert_eq!(kind, "glm");
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].url, "https://example.org/astmora-router");
        assert_eq!(attempted, vec!["minimax-cn(minimax)", "glm-cn(glm)"]);
        assert_eq!(failover_from.as_deref(), Some("minimax-cn"));
    }
}
