use std::time::Duration;

use reqwest::Client;
use serde_json::{json, Value};

const MAX_RERANK_DOCS: usize = 32;
const MAX_RERANK_DOC_CHARS: usize = 2_000;

/// Optional Cross-Encoder Reranker client (compatible with `llama-server --reranking`,
/// Jina, Cohere, vLLM, SiliconFlow, and TEI `/v1/rerank` endpoints).
///
/// Always fails open (`None`) on timeout, HTTP error, or unconfigured state so retrieval
/// degrades seamlessly back to Hybrid FTS5 + Vector RRF.
#[derive(Clone)]
pub struct MemoryReranker {
    endpoint: Option<String>,
    model: Option<String>,
    api_key: Option<String>,
    http: Client,
}

impl Default for MemoryReranker {
    fn default() -> Self {
        Self::disabled()
    }
}

impl MemoryReranker {
    pub fn disabled() -> Self {
        Self {
            endpoint: None,
            model: None,
            api_key: None,
            http: build_rerank_http_client(),
        }
    }

    pub fn new(
        endpoint: impl Into<String>,
        model: impl Into<String>,
        api_key: Option<String>,
    ) -> Self {
        let ep = normalize_opt(Some(endpoint.into()))
            .map(|s| s.trim_end_matches('/').to_owned())
            .filter(|s| !s.is_empty());
        let m = normalize_opt(Some(model.into()));
        let key = normalize_opt(api_key);
        match (ep, m) {
            (Some(endpoint), Some(model)) => Self {
                endpoint: Some(endpoint),
                model: Some(model),
                api_key: key,
                http: build_rerank_http_client(),
            },
            _ => Self::disabled(),
        }
    }

    pub fn from_env() -> Self {
        let flag = first_nonempty_env(&["ASTMORA_RERANK_ENABLED", "ASTMORA_MEMORY_RERANK_ENABLED"])
            .map(|s| s.to_ascii_lowercase());
        if flag
            .as_deref()
            .is_some_and(|v| matches!(v, "0" | "false" | "off" | "no" | "disabled"))
        {
            return Self::disabled();
        }
        let explicit_enabled = flag
            .as_deref()
            .is_some_and(|v| matches!(v, "1" | "true" | "on" | "yes" | "enabled"));
        let cloud_only = first_nonempty_env(&["ASTMORA_LOCAL_MODELS_MODE"]).is_some_and(|v| {
            matches!(
                v.to_ascii_lowercase().as_str(),
                "cloud_only" | "cloud" | "off" | "none" | "disabled"
            )
        });

        let endpoint =
            first_nonempty_env(&["ASTMORA_RERANK_ENDPOINT", "ASTMORA_MEMORY_RERANK_ENDPOINT"]);
        let model = first_nonempty_env(&["ASTMORA_RERANK_MODEL", "ASTMORA_MEMORY_RERANK_MODEL"]);
        let api_key = first_nonempty_env(&[
            "ASTMORA_RERANK_API_KEY",
            "ASTMORA_MEMORY_RERANK_API_KEY",
            "ASTMORA_EMBED_API_KEY",
            "ASTMORA_LLM_API_KEY",
        ]);
        match (endpoint, model) {
            (Some(ep), Some(m)) => {
                if cloud_only && !explicit_enabled && is_local_or_private_rerank_url(&ep) {
                    Self::disabled()
                } else {
                    Self::new(ep, m, api_key)
                }
            }
            _ => Self::disabled(),
        }
    }

    pub fn is_enabled(&self) -> bool {
        self.endpoint.is_some() && self.model.is_some()
    }

    pub fn model(&self) -> Option<&str> {
        self.model.as_deref()
    }

    /// Rerank candidate document texts against `query` within `timeout`.
    /// Returns ordered `(original_index, relevance_score)` sorted descending by score,
    /// or `None` when disabled / timed out / failed.
    pub async fn rerank_with_timeout(
        &self,
        query: &str,
        documents: &[String],
        top_n: usize,
        timeout: Duration,
    ) -> Option<Vec<(usize, f32)>> {
        if !self.is_enabled() || documents.is_empty() || top_n == 0 {
            return None;
        }
        let clean_q = query.trim();
        if clean_q.is_empty() {
            return None;
        }
        let (endpoint, model) = (self.endpoint.as_deref()?, self.model.as_deref()?);
        let url = resolve_rerank_url(endpoint);

        let capped_len = documents.len().min(MAX_RERANK_DOCS);
        let docs_payload: Vec<String> = documents[..capped_len]
            .iter()
            .map(|d| d.trim().chars().take(MAX_RERANK_DOC_CHARS).collect())
            .collect();
        let eff_top_n = top_n.min(capped_len);

        let payload = json!({
            "model": model,
            "query": clean_q,
            "documents": docs_payload,
            "top_n": eff_top_n,
        });

        let mut req = self.http.post(&url).json(&payload);
        if let Some(key) = self.api_key.as_deref() {
            req = req.bearer_auth(key);
        }

        let fut = async move {
            let resp = req.send().await.ok()?;
            if !resp.status().is_success() {
                return None;
            }
            let body: Value = resp.json().await.ok()?;
            parse_rerank_response(&body, capped_len)
        };

        tokio::time::timeout(timeout, fut).await.ok().flatten()
    }
}

/// Reorder and abstention-filter `items` (already ordered by Stage-1 hybrid rank) using
/// Cross-Encoder `(index, score)` pairs via confidence-weighted Stage-1 + Stage-2 fusion.
///
/// - Candidates below `min_score` are cleanly filtered out (abstention guard).
/// - High-confidence Cross-Encoder signals (e.g., negation constraints `0.95` vs `0.15`) dominate
///   ranking decisively, while tiny low-confidence Cross-Encoder jitter on cross-lingual queries
///   cannot overturn a strong Stage-1 dense retrieval #1 hit.
pub fn apply_rerank_scores<T>(
    items: Vec<T>,
    scores: &[(usize, f32)],
    min_score: f32,
    limit: usize,
) -> Vec<T> {
    if items.is_empty() || limit == 0 {
        return Vec::new();
    }
    let mut ranked: Vec<(usize, f32)> = scores
        .iter()
        .copied()
        .filter(|&(idx, score)| idx < items.len() && score >= min_score)
        .map(|(idx, score)| {
            let stage1_prior = 1.0_f32 / (1.0_f32 + 0.35_f32 * (idx as f32));
            let blended = 0.72_f32 * score + 0.28_f32 * stage1_prior;
            (idx, blended)
        })
        .collect();
    ranked.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0)));

    let mut slots: Vec<Option<T>> = items.into_iter().map(Some).collect();
    let mut out = Vec::with_capacity(limit.min(ranked.len()));
    for (idx, _) in ranked {
        if let Some(slot) = slots.get_mut(idx) {
            if let Some(item) = slot.take() {
                out.push(item);
                if out.len() >= limit {
                    break;
                }
            }
        }
    }
    out
}

fn build_rerank_http_client() -> Client {
    Client::builder()
        .connect_timeout(Duration::from_secs(2))
        .build()
        .unwrap_or_else(|_| Client::new())
}

fn normalize_opt(raw: Option<String>) -> Option<String> {
    raw.map(|s| s.trim().to_owned()).filter(|s| !s.is_empty())
}

fn is_local_or_private_rerank_url(raw: &str) -> bool {
    let Ok(url) = reqwest::Url::parse(raw.trim()) else {
        return false;
    };
    let Some(host) = url.host_str() else {
        return false;
    };
    let lower = host.trim_matches(['[', ']']).to_ascii_lowercase();
    if lower == "localhost" || lower.ends_with(".local") || lower.ends_with(".lan") {
        return true;
    }
    if let Ok(ip) = lower.parse::<std::net::IpAddr>() {
        return match ip {
            std::net::IpAddr::V4(v4) => v4.is_loopback() || v4.is_private() || v4.is_link_local(),
            std::net::IpAddr::V6(v6) => v6.is_loopback() || (v6.segments()[0] & 0xfe00) == 0xfc00,
        };
    }
    false
}

fn first_nonempty_env(keys: &[&str]) -> Option<String> {
    keys.iter()
        .find_map(|k| std::env::var(k).ok())
        .and_then(|v| normalize_opt(Some(v)))
}

fn resolve_rerank_url(endpoint: &str) -> String {
    let trimmed = endpoint.trim_end_matches('/');
    if trimmed.ends_with("/rerank") {
        trimmed.to_owned()
    } else {
        format!("{trimmed}/rerank")
    }
}

fn parse_rerank_response(body: &Value, max_len: usize) -> Option<Vec<(usize, f32)>> {
    let arr = body
        .get("results")
        .or_else(|| body.get("data"))
        .and_then(Value::as_array)?;
    let mut out: Vec<(usize, f32)> = Vec::with_capacity(arr.len());
    for item in arr {
        let idx = item.get("index").and_then(Value::as_u64)? as usize;
        if idx >= max_len {
            continue;
        }
        let score = item
            .get("relevance_score")
            .or_else(|| item.get("score"))
            .and_then(Value::as_f64)? as f32;
        if score.is_finite() {
            out.push((idx, score));
        }
    }
    if out.is_empty() {
        return None;
    }
    // `llama-server --reranking` (e.g. `bge-reranker-v2-m3`) returns unbounded raw logits
    // (typically -11..+10), whereas Cohere/Jina/SiliconFlow return calibrated [0, 1] scores.
    // Auto-normalize raw logits through sigmoid so downstream thresholds work uniformly.
    if out.iter().any(|&(_, s)| !(0.0..=1.0).contains(&s)) {
        for (_, score) in &mut out {
            let clamped = score.clamp(-30.0, 30.0);
            *score = 1.0 / (1.0 + (-clamped).exp());
        }
    }
    out.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    Some(out)
}

#[cfg(test)]
mod tests {
    use axum::{routing::post, Json, Router};

    use super::*;

    #[tokio::test]
    async fn reranker_reorders_filters_low_scores_and_fails_open_on_timeout() {
        async fn handle_rerank(Json(body): Json<Value>) -> Json<Value> {
            let query = body["query"].as_str().unwrap_or("");
            if query.contains("slow_timeout") {
                tokio::time::sleep(Duration::from_millis(180)).await;
            }
            let docs = body["documents"].as_array().cloned().unwrap_or_default();
            let results: Vec<Value> = docs
                .iter()
                .enumerate()
                .map(|(i, d)| {
                    let text = d.as_str().unwrap_or("");
                    let score = if text.contains("JDK 17") {
                        0.94
                    } else if text.contains("JDK 21") {
                        0.12
                    } else {
                        0.03
                    };
                    json!({ "index": i, "relevance_score": score })
                })
                .collect();
            Json(json!({ "results": results }))
        }

        let app = Router::new().route("/v1/rerank", post(handle_rerank));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let reranker = MemoryReranker::new(format!("http://{addr}/v1"), "qwen3-reranker-4b", None);
        assert!(reranker.is_enabled());

        let docs = vec![
            "unrelated note about CSS".to_owned(),
            "upgrade test pipeline to JDK 21".to_owned(),
            "do NOT use JDK 21; must pin JAVA_HOME to JDK 17 for Mockito".to_owned(),
        ];
        let scores = reranker
            .rerank_with_timeout("which JDK should be used", &docs, 3, Duration::from_secs(2))
            .await
            .unwrap();
        assert_eq!(scores[0].0, 2);

        let kept = apply_rerank_scores(docs.clone(), &scores, 0.25, 3);
        assert_eq!(kept.len(), 1);
        assert!(kept[0].contains("JDK 17"));

        let timed_out = reranker
            .rerank_with_timeout("slow_timeout", &docs, 3, Duration::from_millis(30))
            .await;
        assert!(timed_out.is_none());

        // Raw unbounded logits from `llama-server --reranking` (e.g. bge-reranker-v2-m3)
        // must be normalized via sigmoid into [0, 1] while preserving descending order.
        let llama_body = json!({
            "object": "list",
            "results": [
                { "index": 0, "relevance_score": -9.975 },
                { "index": 1, "relevance_score": -2.135 },
                { "index": 2, "relevance_score": 6.562 }
            ]
        });
        let norm = parse_rerank_response(&llama_body, 3).unwrap();
        assert_eq!(norm[0].0, 2);
        assert!(norm[0].1 > 0.99);
        assert_eq!(norm[1].0, 1);
        assert!(norm[1].1 > 0.08 && norm[1].1 < 0.15);
        assert_eq!(norm[2].0, 0);
        assert!(norm[2].1 < 0.001);
    }
}
