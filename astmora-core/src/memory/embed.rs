use std::{
    collections::{HashMap, VecDeque},
    sync::{Arc, Mutex},
    time::Duration,
};

use reqwest::Client;
use serde_json::{json, Value};

const MAX_QUERY_EMBED_CACHE: usize = 256;
const MAX_CACHE_KEY_CHARS: usize = 1_000;
const MAX_EMBED_INPUT_CHARS: usize = 4_000;

#[derive(Default)]
struct QueryEmbedCache {
    order: VecDeque<String>,
    entries: HashMap<String, Vec<f32>>,
}

impl QueryEmbedCache {
    fn get(&mut self, key: &str) -> Option<Vec<f32>> {
        let vec = self.entries.get(key)?.clone();
        if let Some(pos) = self.order.iter().position(|k| k == key) {
            self.order.remove(pos);
            self.order.push_back(key.to_owned());
        }
        Some(vec)
    }

    fn insert(&mut self, key: String, vec: Vec<f32>) {
        if let Some(pos) = self.order.iter().position(|k| k == &key) {
            self.order.remove(pos);
        } else if self.order.len() >= MAX_QUERY_EMBED_CACHE {
            if let Some(evicted) = self.order.pop_front() {
                self.entries.remove(&evicted);
            }
        }
        self.order.push_back(key.clone());
        self.entries.insert(key, vec);
    }

    fn len(&self) -> usize {
        self.entries.len()
    }
}

/// Optional OpenAI-compatible dense embedding client with bounded query cache,
/// strict timeouts, dimension/finiteness validation, and clean offline fail-open semantics.
#[derive(Clone)]
pub struct MemoryEmbedder {
    endpoint: Option<String>,
    model: Option<String>,
    api_key: Option<String>,
    model_key: String,
    query_prefix: Option<String>,
    http: Client,
    cache: Arc<Mutex<QueryEmbedCache>>,
}

impl Default for MemoryEmbedder {
    fn default() -> Self {
        Self::disabled()
    }
}

impl MemoryEmbedder {
    pub fn disabled() -> Self {
        Self {
            endpoint: None,
            model: None,
            api_key: None,
            model_key: String::new(),
            query_prefix: None,
            http: build_embed_http_client(),
            cache: Arc::new(Mutex::new(QueryEmbedCache::default())),
        }
    }

    pub fn new(
        endpoint: impl Into<String>,
        model: impl Into<String>,
        api_key: Option<String>,
    ) -> Self {
        let norm_endpoint = normalize_endpoint(&endpoint.into());
        let norm_model = normalize_opt_string(Some(model.into()));
        let norm_key = normalize_opt_string(api_key);
        match (norm_endpoint, norm_model) {
            (Some(ep), Some(m)) => {
                // Keep `model_key` decoupled from transport IP/host/port so migrating the
                // embedding node (e.g. LAN IP <-> localhost tunnel) never invalidates vectors.
                let model_key = normalize_embed_model_key(&m);
                let query_prefix = infer_default_query_prefix(&m);
                Self {
                    endpoint: Some(ep),
                    model: Some(m),
                    api_key: norm_key,
                    model_key,
                    query_prefix,
                    http: build_embed_http_client(),
                    cache: Arc::new(Mutex::new(QueryEmbedCache::default())),
                }
            }
            _ => Self::disabled(),
        }
    }

    pub fn from_env() -> Self {
        let flag = first_nonempty_env(&["ASTMORA_EMBED_ENABLED", "ASTMORA_MEMORY_EMBED_ENABLED"])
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
            first_nonempty_env(&["ASTMORA_EMBED_ENDPOINT", "ASTMORA_MEMORY_EMBED_ENDPOINT"]);
        let model = first_nonempty_env(&["ASTMORA_EMBED_MODEL", "ASTMORA_MEMORY_EMBED_MODEL"]);
        let api_key = first_nonempty_env(&[
            "ASTMORA_EMBED_API_KEY",
            "ASTMORA_MEMORY_EMBED_API_KEY",
            "ASTMORA_NEXT_LLM_API_KEY",
            "ASTMORA_LLM_API_KEY",
        ]);
        let mut embedder = match (endpoint, model) {
            (Some(ep), Some(m)) => {
                if cloud_only && !explicit_enabled && is_local_or_private_url(&ep) {
                    Self::disabled()
                } else {
                    Self::new(ep, m, api_key)
                }
            }
            _ => Self::disabled(),
        };
        if let Some(raw_prefix) = first_raw_env(&[
            "ASTMORA_EMBED_QUERY_PREFIX",
            "ASTMORA_MEMORY_EMBED_QUERY_PREFIX",
        ]) {
            let trimmed = raw_prefix.trim();
            if trimmed.is_empty()
                || trimmed.eq_ignore_ascii_case("none")
                || trimmed.eq_ignore_ascii_case("off")
            {
                embedder.query_prefix = None;
            } else {
                embedder.query_prefix = Some(raw_prefix);
            }
        }
        embedder
    }

    pub fn with_query_prefix(mut self, prefix: Option<String>) -> Self {
        self.query_prefix = prefix.filter(|s| !s.is_empty());
        self
    }

    pub fn query_prefix(&self) -> Option<&str> {
        self.query_prefix.as_deref()
    }

    pub fn is_enabled(&self) -> bool {
        self.endpoint.is_some() && self.model.is_some()
    }

    pub fn model_key(&self) -> &str {
        &self.model_key
    }

    pub fn endpoint(&self) -> Option<&str> {
        self.endpoint.as_deref()
    }

    pub fn model(&self) -> Option<&str> {
        self.model.as_deref()
    }

    pub fn cache_len(&self) -> usize {
        self.cache.lock().unwrap_or_else(|e| e.into_inner()).len()
    }

    /// Embed a search query using any model-appropriate asymmetric instruction prefix
    /// (e.g., Qwen3-Embedding `Instruct: ...\nQuery: `). Document indexing and doc-to-doc
    /// conflict detection should continue using raw `embed_text_with_timeout`.
    pub async fn embed_query_with_timeout(
        &self,
        query: &str,
        timeout: Duration,
    ) -> Option<Vec<f32>> {
        if !self.is_enabled() {
            return None;
        }
        let clean = query.trim();
        if clean.is_empty() {
            return None;
        }
        if let Some(prefix) = self.query_prefix.as_deref() {
            let formatted = format!("{prefix}{clean}");
            self.embed_text_with_timeout(&formatted, timeout).await
        } else {
            self.embed_text_with_timeout(clean, timeout).await
        }
    }

    pub async fn embed_text_with_timeout(&self, text: &str, timeout: Duration) -> Option<Vec<f32>> {
        if !self.is_enabled() {
            return None;
        }
        let clean = text.trim();
        if clean.is_empty() {
            return None;
        }
        let cache_key = normalize_cache_key(clean);
        if let Some(cached) = self
            .cache
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&cache_key)
        {
            return Some(cached);
        }

        let input: Vec<String> = vec![clean.chars().take(MAX_EMBED_INPUT_CHARS).collect()];
        let mut batch = self.request_embeddings(&input, timeout).await?;
        let vec = batch.pop()?;
        self.cache
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(cache_key, vec.clone());
        Some(vec)
    }

    pub async fn embed_batch_with_timeout(
        &self,
        texts: &[String],
        timeout: Duration,
    ) -> Option<Vec<Vec<f32>>> {
        if !self.is_enabled() {
            return None;
        }
        if texts.is_empty() {
            return Some(Vec::new());
        }
        let inputs: Vec<String> = texts
            .iter()
            .map(|t| t.trim().chars().take(MAX_EMBED_INPUT_CHARS).collect())
            .collect();
        if inputs.iter().any(String::is_empty) {
            return None;
        }
        self.request_embeddings(&inputs, timeout).await
    }

    async fn request_embeddings(
        &self,
        inputs: &[String],
        timeout: Duration,
    ) -> Option<Vec<Vec<f32>>> {
        let (endpoint, model) = (self.endpoint.as_deref()?, self.model.as_deref()?);
        let url = resolve_embeddings_url(endpoint);
        let payload = if inputs.len() == 1 {
            json!({
                "model": model,
                "input": inputs[0],
            })
        } else {
            json!({
                "model": model,
                "input": inputs,
            })
        };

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
            parse_embeddings_response(&body, inputs.len())
        };

        tokio::time::timeout(timeout, fut).await.ok().flatten()
    }
}

fn build_embed_http_client() -> Client {
    Client::builder()
        .connect_timeout(Duration::from_secs(2))
        .build()
        .unwrap_or_else(|_| Client::new())
}

pub fn normalize_embed_model_key(model: &str) -> String {
    let trimmed = model.trim();
    if trimmed.is_empty() {
        String::new()
    } else {
        format!("embed::{}", trimmed.to_ascii_lowercase())
    }
}

fn normalize_opt_string(raw: Option<String>) -> Option<String> {
    raw.map(|s| s.trim().to_owned()).filter(|s| !s.is_empty())
}

fn normalize_endpoint(raw: &str) -> Option<String> {
    let clean = raw.trim().trim_end_matches('/');
    if clean.is_empty() {
        None
    } else {
        Some(clean.to_owned())
    }
}

fn resolve_embeddings_url(endpoint: &str) -> String {
    let trimmed = endpoint.trim_end_matches('/');
    if trimmed.ends_with("/embeddings") {
        trimmed.to_owned()
    } else {
        format!("{trimmed}/embeddings")
    }
}

fn is_local_or_private_url(raw: &str) -> bool {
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
        .and_then(|v| normalize_opt_string(Some(v)))
}

fn first_raw_env(keys: &[&str]) -> Option<String> {
    keys.iter().find_map(|k| std::env::var(k).ok())
}

fn infer_default_query_prefix(model: &str) -> Option<String> {
    let lower = model.to_ascii_lowercase();
    if lower.contains("qwen3") && lower.contains("embed") {
        Some("Instruct: Retrieve relevant memory records matching the query\nQuery: ".to_owned())
    } else if lower.contains("e5-") || lower.ends_with("-e5") || lower.contains("/e5") {
        Some("query: ".to_owned())
    } else {
        None
    }
}

fn normalize_cache_key(text: &str) -> String {
    text.trim()
        .to_lowercase()
        .chars()
        .take(MAX_CACHE_KEY_CHARS)
        .collect()
}

fn parse_embeddings_response(body: &Value, expected_len: usize) -> Option<Vec<Vec<f32>>> {
    let data = body.get("data").and_then(Value::as_array)?;
    if data.len() != expected_len {
        return None;
    }

    let mut indexed: Vec<(usize, Vec<f32>)> = Vec::with_capacity(data.len());
    for (fallback_idx, item) in data.iter().enumerate() {
        let idx = item
            .get("index")
            .and_then(Value::as_u64)
            .map(|u| u as usize)
            .unwrap_or(fallback_idx);
        let arr = item.get("embedding").and_then(Value::as_array)?;
        let mut vec: Vec<f32> = arr
            .iter()
            .filter_map(|v| v.as_f64().map(|f| f as f32))
            .collect();
        if vec.len() != arr.len() || !l2_normalize(&mut vec) {
            return None;
        }
        indexed.push((idx, vec));
    }

    indexed.sort_by_key(|(idx, _)| *idx);
    let out: Vec<Vec<f32>> = indexed.into_iter().map(|(_, v)| v).collect();
    let expected_dim = out.first()?.len();
    if out.iter().any(|v| v.len() != expected_dim) {
        return None;
    }
    Some(out)
}

pub fn l2_normalize(vec: &mut [f32]) -> bool {
    if vec.is_empty() || vec.iter().any(|v| !v.is_finite()) {
        return false;
    }
    let norm_sq: f32 = vec.iter().map(|v| v * v).sum();
    if !norm_sq.is_finite() || norm_sq <= 1e-12 {
        return false;
    }
    let inv = 1.0 / norm_sq.sqrt();
    for v in vec.iter_mut() {
        *v *= inv;
    }
    true
}

pub fn cosine_similarity(a: &[f32], b: &[f32]) -> f32 {
    super::vec_index::dot_f32_unrolled(a, b)
}

pub fn encode_vec_f32_le(vec: &[f32]) -> Vec<u8> {
    let mut out = Vec::with_capacity(vec.len() * 4);
    for &v in vec {
        out.extend_from_slice(&v.to_le_bytes());
    }
    out
}

pub fn decode_vec_f32_le(bytes: &[u8]) -> Vec<f32> {
    if !bytes.len().is_multiple_of(4) {
        return Vec::new();
    }
    bytes
        .as_chunks::<4>()
        .0
        .iter()
        .map(|&c| f32::from_le_bytes(c))
        .collect()
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use axum::{extract::State, routing::post, Json, Router};

    use super::*;

    #[test]
    fn vector_helpers_normalize_cosine_dim_safety_and_roundtrip() {
        let mut v = vec![3.0_f32, 4.0];
        assert!(l2_normalize(&mut v));
        assert!((v[0] - 0.6).abs() < 1e-5);
        assert!((v[1] - 0.8).abs() < 1e-5);
        assert!((cosine_similarity(&v, &v) - 1.0).abs() < 1e-5);

        // Mismatched dimensions safely yield 0.0.
        assert_eq!(cosine_similarity(&v, &[1.0, 0.0, 0.0]), 0.0);
        // Zero / non-finite vectors fail normalization cleanly.
        assert!(!l2_normalize(&mut [0.0, 0.0]));
        assert!(!l2_normalize(&mut [f32::NAN, 1.0]));
        assert!(!l2_normalize(&mut []));

        let bytes = encode_vec_f32_le(&v);
        assert_eq!(decode_vec_f32_le(&bytes), v);
        assert!(decode_vec_f32_le(&[1, 2, 3]).is_empty());
    }

    #[test]
    fn model_key_is_stable_across_endpoint_migrations() {
        let a = MemoryEmbedder::new("http://192.168.31.104:11435/v1", "Qwen3-Embedding-4B", None);
        let b = MemoryEmbedder::new("http://127.0.0.1:11435/v1/", "qwen3-embedding-4b", None);
        assert_eq!(a.model_key(), "embed::qwen3-embedding-4b");
        assert_eq!(a.model_key(), b.model_key());
    }

    #[test]
    fn query_cache_stays_strictly_bounded() {
        let mut cache = QueryEmbedCache::default();
        for i in 0..300 {
            cache.insert(format!("query-{i}"), vec![i as f32, 1.0]);
        }
        assert_eq!(cache.len(), MAX_QUERY_EMBED_CACHE);
        assert!(cache.get("query-0").is_none());
        assert!(cache.get("query-299").is_some());
    }

    #[tokio::test]
    async fn mock_openai_embeddings_single_batch_cache_and_timeout_fail_open() {
        #[derive(Clone)]
        struct MockState {
            hits: Arc<AtomicUsize>,
        }

        async fn handle_embed(State(st): State<MockState>, Json(body): Json<Value>) -> Json<Value> {
            st.hits.fetch_add(1, Ordering::SeqCst);
            let input = &body["input"];
            if let Some(arr) = input.as_array() {
                if arr
                    .iter()
                    .any(|v| v.as_str() == Some("slow_timeout_trigger"))
                {
                    tokio::time::sleep(Duration::from_millis(200)).await;
                }
                // Intentionally emit out-of-order index values to verify sorting.
                let items: Vec<Value> = arr
                    .iter()
                    .enumerate()
                    .rev()
                    .map(|(idx, val)| {
                        let s = val.as_str().unwrap_or("");
                        let vec = if s.contains("database") {
                            vec![0.0, 1.0, 0.0]
                        } else {
                            vec![1.0, 0.0, 0.0]
                        };
                        json!({ "index": idx, "embedding": vec })
                    })
                    .collect();
                Json(json!({ "data": items }))
            } else {
                let s = input.as_str().unwrap_or("");
                if s == "slow_timeout_trigger" {
                    tokio::time::sleep(Duration::from_millis(200)).await;
                }
                let vec = if s.contains("database") {
                    vec![0.0, 1.0, 0.0]
                } else {
                    vec![2.0, 0.0, 0.0]
                };
                Json(json!({ "data": [{ "index": 0, "embedding": vec }] }))
            }
        }

        let hits = Arc::new(AtomicUsize::new(0));
        let app = Router::new()
            .route("/v1/embeddings", post(handle_embed))
            .with_state(MockState { hits: hits.clone() });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let embedder = MemoryEmbedder::new(
            format!("http://{addr}/v1"),
            "text-embedding-test",
            Some("test-key".into()),
        );
        assert!(embedder.is_enabled());
        assert!(embedder.model_key().ends_with("::text-embedding-test"));

        let v1 = embedder
            .embed_text_with_timeout("query cache hit", Duration::from_secs(2))
            .await
            .unwrap();
        assert_eq!(v1, vec![1.0, 0.0, 0.0]);
        assert_eq!(hits.load(Ordering::SeqCst), 1);
        assert_eq!(embedder.cache_len(), 1);

        // Repeated normalized query hits bounded cache without HTTP request.
        let v1_cached = embedder
            .embed_text_with_timeout("  QUERY CACHE HIT ", Duration::from_secs(2))
            .await
            .unwrap();
        assert_eq!(v1_cached, v1);
        assert_eq!(hits.load(Ordering::SeqCst), 1);

        // Batch request preserves input ordering even when server reverses `data`.
        let batch = embedder
            .embed_batch_with_timeout(
                &["alpha".to_owned(), "database schema".to_owned()],
                Duration::from_secs(2),
            )
            .await
            .unwrap();
        assert_eq!(batch.len(), 2);
        assert_eq!(batch[0], vec![1.0, 0.0, 0.0]);
        assert_eq!(batch[1], vec![0.0, 1.0, 0.0]);

        // Strict timeout fails open cleanly returning None.
        let timed_out = embedder
            .embed_text_with_timeout("slow_timeout_trigger", Duration::from_millis(30))
            .await;
        assert!(timed_out.is_none());
    }

    #[tokio::test]
    async fn qwen3_embedding_applies_asymmetric_query_prefix_only_to_queries() {
        let seen = Arc::new(Mutex::new(Vec::<String>::new()));
        let seen_state = seen.clone();
        let app = Router::new().route(
            "/v1/embeddings",
            post(move |Json(body): Json<Value>| {
                let seen = seen_state.clone();
                async move {
                    if let Some(s) = body["input"].as_str() {
                        seen.lock().unwrap().push(s.to_owned());
                    }
                    Json(json!({ "data": [{ "index": 0, "embedding": [1.0, 0.0] }] }))
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let embedder = MemoryEmbedder::new(format!("http://{addr}/v1"), "qwen3-embedding-4b", None);
        assert!(embedder.query_prefix().is_some());

        let _ = embedder
            .embed_text_with_timeout("document fact text", Duration::from_secs(2))
            .await
            .unwrap();
        let _ = embedder
            .embed_query_with_timeout("what is the fact", Duration::from_secs(2))
            .await
            .unwrap();

        let captured = seen.lock().unwrap().clone();
        assert_eq!(captured.len(), 2);
        assert_eq!(captured[0], "document fact text");
        assert!(captured[1].starts_with("Instruct: Retrieve relevant memory records"));
        assert!(captured[1].ends_with("Query: what is the fact"));
    }
}
