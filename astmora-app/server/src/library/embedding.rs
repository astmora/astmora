use std::{
    collections::VecDeque,
    sync::{Arc, Mutex as StdMutex},
    time::Duration,
};

use reqwest::Client;
use serde_json::{json, Value};

pub const LOCAL_EMBED_DIM: usize = 256;
const QUERY_CACHE_CAP: usize = 256;

/// Pluggable dense vector embedder:
/// - When `endpoint` + `model` are configured (OpenAI-compatible `/v1/embeddings`), calls remote API
///   with strict timeout and falls back cleanly to local deterministic multilingual embedding.
/// - Works 100% offline with zero external services via hashed character n-gram + CJK bigram +
///   word-token projection (256-dim L2-normalized dense vector).
#[derive(Clone)]
pub struct Embedder {
    endpoint: Option<String>,
    api_key: Option<String>,
    model: Option<String>,
    http: Client,
    query_cache: Arc<StdMutex<VecDeque<(String, Vec<f32>)>>>,
}

impl Default for Embedder {
    fn default() -> Self {
        Self::local_only()
    }
}

impl Embedder {
    pub fn local_only() -> Self {
        let http = Client::builder()
            .timeout(Duration::from_secs(6))
            .build()
            .unwrap_or_else(|_| Client::new());
        Self {
            endpoint: None,
            api_key: None,
            model: None,
            http,
            query_cache: Arc::new(StdMutex::new(VecDeque::new())),
        }
    }

    pub fn with_endpoint(
        endpoint: impl Into<String>,
        model: impl Into<String>,
        api_key: Option<String>,
    ) -> Self {
        let http = Client::builder()
            .timeout(Duration::from_secs(6))
            .build()
            .unwrap_or_else(|_| Client::new());
        Self {
            endpoint: Some(endpoint.into()),
            api_key,
            model: Some(model.into()),
            http,
            query_cache: Arc::new(StdMutex::new(VecDeque::new())),
        }
    }

    pub fn from_env() -> Self {
        let endpoint = std::env::var("ASTMORA_MIND_EMBED_ENDPOINT")
            .or_else(|_| std::env::var("ASTMORA_EMBED_ENDPOINT"))
            .or_else(|_| std::env::var("ASTMORA_MEMORY_EMBED_ENDPOINT"))
            .ok()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty());
        let api_key = std::env::var("ASTMORA_MIND_EMBED_API_KEY")
            .or_else(|_| std::env::var("ASTMORA_EMBED_API_KEY"))
            .or_else(|_| std::env::var("ASTMORA_MEMORY_EMBED_API_KEY"))
            .or_else(|_| std::env::var("ASTMORA_LLM_API_KEY"))
            .ok()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty());
        let model = std::env::var("ASTMORA_MIND_EMBED_MODEL")
            .or_else(|_| std::env::var("ASTMORA_EMBED_MODEL"))
            .or_else(|_| std::env::var("ASTMORA_MEMORY_EMBED_MODEL"))
            .ok()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty());
        let http = Client::builder()
            .timeout(Duration::from_secs(6))
            .build()
            .unwrap_or_else(|_| Client::new());
        Self {
            endpoint,
            api_key,
            model,
            http,
            query_cache: Arc::new(StdMutex::new(VecDeque::new())),
        }
    }

    pub fn is_local_hash(&self) -> bool {
        self.endpoint.is_none() || self.model.is_none()
    }

    pub fn remote_enabled(&self) -> bool {
        self.endpoint.is_some() && self.model.is_some()
    }

    pub fn is_remote_enabled(&self) -> bool {
        self.remote_enabled()
    }

    pub fn mode_label(&self) -> String {
        match (&self.endpoint, &self.model) {
            (Some(_), Some(m)) => format!("remote({m})+local_fallback"),
            _ => format!("local_dense_{LOCAL_EMBED_DIM}d"),
        }
    }

    fn cache_get(&self, key: &str) -> Option<Vec<f32>> {
        let mut cache = self.query_cache.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(pos) = cache.iter().position(|(k, _)| k == key) {
            if let Some(entry) = cache.remove(pos) {
                let out = entry.1.clone();
                cache.push_back(entry);
                return Some(out);
            }
        }
        None
    }

    fn cache_put(&self, key: String, vec: Vec<f32>) {
        if vec.is_empty() {
            return;
        }
        let mut cache = self.query_cache.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(pos) = cache.iter().position(|(k, _)| k == &key) {
            cache.remove(pos);
        }
        if cache.len() >= QUERY_CACHE_CAP {
            cache.pop_front();
        }
        cache.push_back((key, vec));
    }

    pub async fn embed(&self, text: &str) -> Vec<f32> {
        if let (Some(endpoint), Some(model)) = (self.endpoint.as_deref(), self.model.as_deref()) {
            let key = format!("doc:{}", text.trim());
            if let Some(cached) = self.cache_get(&key) {
                return cached;
            }
            if let Ok(vec) = self.embed_remote(endpoint, model, text).await {
                if !vec.is_empty() {
                    self.cache_put(key, vec.clone());
                    return vec;
                }
            }
        }
        embed_local(text)
    }

    /// Batch-embed multiple documents with chunked remote `/v1/embeddings` requests (16 items/batch),
    /// falling back per-item to `embed_local` when offline or on remote failure.
    pub async fn embed_batch(&self, texts: &[String]) -> Vec<Vec<f32>> {
        if texts.is_empty() {
            return Vec::new();
        }
        let (Some(endpoint), Some(model)) = (self.endpoint.as_deref(), self.model.as_deref())
        else {
            return texts.iter().map(|t| embed_local(t)).collect();
        };

        let mut results: Vec<Option<Vec<f32>>> = vec![None; texts.len()];
        let mut misses: Vec<(usize, String, String)> = Vec::new();
        for (idx, text) in texts.iter().enumerate() {
            let key = format!("doc:{}", text.trim());
            if let Some(cached) = self.cache_get(&key) {
                results[idx] = Some(cached);
            } else {
                misses.push((idx, key, text.clone()));
            }
        }

        for chunk in misses.chunks(16) {
            let inputs: Vec<String> = chunk
                .iter()
                .map(|(_, _, t)| t.chars().take(4000).collect::<String>())
                .collect();
            match self.embed_remote_batch(endpoint, model, &inputs).await {
                Ok(vecs) if vecs.len() == chunk.len() => {
                    for ((idx, key, text), vec) in chunk.iter().zip(vecs.into_iter()) {
                        if !vec.is_empty() {
                            self.cache_put(key.clone(), vec.clone());
                            results[*idx] = Some(vec);
                        } else {
                            results[*idx] = Some(embed_local(text));
                        }
                    }
                }
                _ => {
                    // Fallback per item (allows partial remote recovery or clean local fallback)
                    for (idx, key, text) in chunk {
                        let vec = match self.embed_remote(endpoint, model, text).await {
                            Ok(v) if !v.is_empty() => {
                                self.cache_put(key.clone(), v.clone());
                                v
                            }
                            _ => embed_local(text),
                        };
                        results[*idx] = Some(vec);
                    }
                }
            }
        }

        results
            .into_iter()
            .enumerate()
            .map(|(i, opt)| opt.unwrap_or_else(|| embed_local(&texts[i])))
            .collect()
    }

    /// Embed a search query with asymmetric instruction prefix when using models such as
    /// Qwen3-Embedding or E5; falls back cleanly to raw local dense projection offline.
    pub async fn embed_query(&self, query: &str) -> Vec<f32> {
        if let (Some(endpoint), Some(model)) = (self.endpoint.as_deref(), self.model.as_deref()) {
            let formatted = format_query_for_model(model, query);
            let key = format!("q:{formatted}");
            if let Some(cached) = self.cache_get(&key) {
                return cached;
            }
            if let Ok(vec) = self.embed_remote(endpoint, model, &formatted).await {
                if !vec.is_empty() {
                    self.cache_put(key, vec.clone());
                    return vec;
                }
            }
        }
        embed_local(query)
    }

    /// Fail-open query embedding bounded by `timeout`: returns `Some(vec)` immediately when offline/local
    /// or cached, `Some(vec)` on remote hit before deadline, or `None` on timeout/remote error so FTS5 still runs.
    pub async fn embed_query_with_timeout(
        &self,
        query: &str,
        timeout: Duration,
    ) -> Option<Vec<f32>> {
        let clean = query.trim();
        if clean.is_empty() {
            return None;
        }
        let (Some(endpoint), Some(model)) = (self.endpoint.as_deref(), self.model.as_deref())
        else {
            return Some(embed_local(clean));
        };
        let formatted = format_query_for_model(model, clean);
        let key = format!("q:{formatted}");
        if let Some(cached) = self.cache_get(&key) {
            return Some(cached);
        }
        match tokio::time::timeout(timeout, self.embed_remote(endpoint, model, &formatted)).await {
            Ok(Ok(vec)) if !vec.is_empty() => {
                self.cache_put(key, vec.clone());
                Some(vec)
            }
            _ => None,
        }
    }

    async fn embed_remote(
        &self,
        endpoint: &str,
        model: &str,
        text: &str,
    ) -> Result<Vec<f32>, String> {
        let url = if endpoint.ends_with("/embeddings") {
            endpoint.to_owned()
        } else {
            format!("{}/embeddings", endpoint.trim_end_matches('/'))
        };
        let mut req = self.http.post(&url).json(&json!({
            "model": model,
            "input": text.chars().take(4000).collect::<String>(),
        }));
        if let Some(key) = self.api_key.as_deref() {
            req = req.bearer_auth(key);
        }
        let resp = req.send().await.map_err(|e| e.to_string())?;
        if !resp.status().is_success() {
            return Err(format!("embed HTTP {}", resp.status()));
        }
        let body: Value = resp.json().await.map_err(|e| e.to_string())?;
        let arr = body
            .get("data")
            .and_then(Value::as_array)
            .and_then(|a| a.first())
            .and_then(|item| item.get("embedding"))
            .and_then(Value::as_array)
            .ok_or_else(|| "missing embedding array".to_owned())?;
        let mut out: Vec<f32> = arr
            .iter()
            .filter_map(|v| v.as_f64().map(|f| f as f32))
            .collect();
        l2_normalize(&mut out);
        Ok(out)
    }

    async fn embed_remote_batch(
        &self,
        endpoint: &str,
        model: &str,
        inputs: &[String],
    ) -> Result<Vec<Vec<f32>>, String> {
        if inputs.len() == 1 {
            return Ok(vec![self.embed_remote(endpoint, model, &inputs[0]).await?]);
        }
        let url = if endpoint.ends_with("/embeddings") {
            endpoint.to_owned()
        } else {
            format!("{}/embeddings", endpoint.trim_end_matches('/'))
        };
        let mut req = self.http.post(&url).json(&json!({
            "model": model,
            "input": inputs,
        }));
        if let Some(key) = self.api_key.as_deref() {
            req = req.bearer_auth(key);
        }
        let resp = req.send().await.map_err(|e| e.to_string())?;
        if !resp.status().is_success() {
            return Err(format!("embed batch HTTP {}", resp.status()));
        }
        let body: Value = resp.json().await.map_err(|e| e.to_string())?;
        let data = body
            .get("data")
            .and_then(Value::as_array)
            .ok_or_else(|| "missing batch data array".to_owned())?;
        if data.len() != inputs.len() {
            return Err(format!(
                "embed batch length mismatch: expected {}, got {}",
                inputs.len(),
                data.len()
            ));
        }
        let mut indexed: Vec<(usize, Vec<f32>)> = Vec::with_capacity(data.len());
        for (fallback_idx, item) in data.iter().enumerate() {
            let idx = item
                .get("index")
                .and_then(Value::as_u64)
                .map(|u| u as usize)
                .unwrap_or(fallback_idx);
            let arr = item
                .get("embedding")
                .and_then(Value::as_array)
                .ok_or_else(|| "missing batch embedding array".to_owned())?;
            let mut vec: Vec<f32> = arr
                .iter()
                .filter_map(|v| v.as_f64().map(|f| f as f32))
                .collect();
            l2_normalize(&mut vec);
            indexed.push((idx, vec));
        }
        indexed.sort_by_key(|(idx, _)| *idx);
        Ok(indexed.into_iter().map(|(_, v)| v).collect())
    }
}

fn format_query_for_model(model: &str, query: &str) -> String {
    let clean = query.trim();
    if let Ok(raw) = std::env::var("ASTMORA_MIND_EMBED_QUERY_PREFIX")
        .or_else(|_| std::env::var("ASTMORA_EMBED_QUERY_PREFIX"))
    {
        let t = raw.trim();
        if t.is_empty() || t.eq_ignore_ascii_case("none") || t.eq_ignore_ascii_case("off") {
            return clean.to_owned();
        }
        return format!("{raw}{clean}");
    }
    let lower = model.to_ascii_lowercase();
    if lower.contains("qwen3") && lower.contains("embed") {
        format!("Instruct: Retrieve relevant memory and knowledge records matching the query\nQuery: {clean}")
    } else if lower.contains("e5-") || lower.ends_with("-e5") || lower.contains("/e5") {
        format!("query: {clean}")
    } else {
        clean.to_owned()
    }
}

/// Fast deterministic multilingual local dense vectorization (256-dim L2-normalized):
/// combines word tokens, ASCII character trigrams (captures morphological variants & stems),
/// and CJK unigrams + bigrams + semantic synonym buckets so paraphrases and typos still score well.
pub fn embed_local(text: &str) -> Vec<f32> {
    let mut vec = vec![0.0_f32; LOCAL_EMBED_DIM];
    let lower = text.to_lowercase();

    // 1. Word-level & CJK tokens from core FTS tokenizer.
    let fts_tokens = astmora_core::domain::tokenize_for_fts(&lower);
    for tok in fts_tokens.split_whitespace() {
        if tok.is_empty() {
            continue;
        }
        let weight = if tok.chars().count() >= 2 {
            1.4_f32
        } else {
            0.6_f32
        };
        project_feature(&mut vec, tok, weight);
        // Subword trigrams for ASCII words >= 4 chars (helps morphological similarity).
        if tok.is_ascii() && tok.len() >= 4 {
            let padded = format!("^{tok}$");
            let bytes = padded.as_bytes();
            for w in bytes.windows(3) {
                if let Ok(tri) = std::str::from_utf8(w) {
                    project_feature(&mut vec, tri, 0.45);
                }
            }
        }
    }

    // 2. Concept cluster projections (bridges common bilingual paraphrases offline).
    for (concept, keywords) in CONCEPT_CLUSTERS {
        let mut matched = false;
        for kw in *keywords {
            if lower.contains(kw) {
                matched = true;
                break;
            }
        }
        if matched {
            project_feature(&mut vec, concept, 2.2);
        }
    }

    l2_normalize(&mut vec);
    vec
}

const CONCEPT_CLUSTERS: &[(&str, &[&str])] = &[
    (
        "__c:deploy",
        &[
            "蓝绿", "灰度", "发布", "部署", "切流", "deploy", "release", "rollout", "canary",
        ],
    ),
    (
        "__c:port",
        &[
            "端口", "监听", "port", "listen", "bind", "8000", "8100", "8200",
        ],
    ),
    (
        "__c:auth",
        &[
            "认证", "鉴权", "令牌", "token", "bearer", "password", "secret", "密钥", "凭据",
        ],
    ),
    (
        "__c:build",
        &[
            "编译", "构建", "cargo", "tauri", "vite", "npm", "build", "compile",
        ],
    ),
    (
        "__c:db",
        &[
            "数据库",
            "sqlite",
            "fts5",
            "mysql",
            "postgres",
            "sql",
            "表",
            "索引",
        ],
    ),
    (
        "__c:device",
        &[
            "设备", "桌面", "windows", "linux", "android", "work-m", "远程", "接入",
        ],
    ),
    (
        "__c:memory",
        &[
            "记忆",
            "遗忘",
            "冲突",
            "知识库",
            "文档",
            "memory",
            "knowledge",
            "wiki",
        ],
    ),
    (
        "__c:pref",
        &[
            "偏好", "习惯", "不要", "禁止", "必须", "规则", "prefer", "never", "always",
        ],
    ),
];

fn project_feature(vec: &mut [f32], feature: &str, weight: f32) {
    // Dual-hash signed random projection (reduces hash collision variance).
    let h1 = fnv1a_64(feature.as_bytes(), 0xcbf2_9ce4_8422_2325);
    let h2 = fnv1a_64(feature.as_bytes(), 0x8422_2325_cbf2_9ce4);
    let idx1 = (h1 as usize) % vec.len();
    let sign1 = if (h1 >> 63) == 0 { 1.0_f32 } else { -1.0_f32 };
    vec[idx1] += sign1 * weight;

    let idx2 = (h2 as usize) % vec.len();
    let sign2 = if (h2 >> 63) == 0 { 1.0_f32 } else { -1.0_f32 };
    vec[idx2] += sign2 * weight * 0.7;
}

fn fnv1a_64(bytes: &[u8], seed: u64) -> u64 {
    let mut hash = seed;
    for &b in bytes {
        hash ^= u64::from(b);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

pub fn l2_normalize(vec: &mut [f32]) {
    let norm_sq: f32 = vec.iter().map(|v| v * v).sum();
    if norm_sq > 1e-12 {
        let inv = 1.0 / norm_sq.sqrt();
        for v in vec.iter_mut() {
            *v *= inv;
        }
    }
}

pub fn cosine_similarity(a: &[f32], b: &[f32]) -> f32 {
    astmora_core::memory::dot_f32_unrolled(a, b)
}

pub fn encode_vec_bytes(vec: &[f32]) -> Vec<u8> {
    let mut out = Vec::with_capacity(vec.len() * 4);
    for &v in vec {
        out.extend_from_slice(&v.to_le_bytes());
    }
    out
}

pub fn decode_vec_bytes(bytes: &[u8]) -> Vec<f32> {
    if !bytes.len().is_multiple_of(4) {
        return Vec::new();
    }
    bytes
        .chunks_exact(4)
        .map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]]))
        .collect()
}
