use std::time::Duration;

use astmora_core::memory::MemoryEmbedder;

pub const LOCAL_EMBED_DIM: usize = 256;
pub const LOCAL_EMBED_MODEL_KEY: &str = "local::hash-256d";

/// Unified dense vector embedder shared with `astmora-core`:
/// - When remote `/v1/embeddings` is configured (`MemoryEmbedder::is_enabled()`), shares the exact
///   same HTTP client, bounded LRU query cache, transport-agnostic `model_key`, and asymmetric
///   query instruction prefix with Core Memory — and **fails open cleanly** (returns empty `Vec`
///   instead of silently writing degraded 256d hash vectors into the DB during transient outages).
/// - When explicitly running offline (`!remote_enabled()`), provides deterministic 256-dim local
///   multilingual dense projections (`local::hash-256d`).
#[derive(Clone)]
pub struct Embedder {
    core: MemoryEmbedder,
}

impl Default for Embedder {
    fn default() -> Self {
        Self::local_only()
    }
}

impl Embedder {
    pub fn local_only() -> Self {
        Self {
            core: MemoryEmbedder::disabled(),
        }
    }

    pub fn from_core(core: MemoryEmbedder) -> Self {
        Self { core }
    }

    pub fn with_endpoint(
        endpoint: impl Into<String>,
        model: impl Into<String>,
        api_key: Option<String>,
    ) -> Self {
        Self {
            core: MemoryEmbedder::new(endpoint, model, api_key),
        }
    }

    pub fn from_env() -> Self {
        let endpoint = std::env::var("ASTMORA_MIND_EMBED_ENDPOINT")
            .ok()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty());
        let model = std::env::var("ASTMORA_MIND_EMBED_MODEL")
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

        let mut core = match (endpoint, model) {
            (Some(ep), Some(m)) => MemoryEmbedder::new(ep, m, api_key),
            _ => MemoryEmbedder::from_env(),
        };
        if let Ok(raw_prefix) = std::env::var("ASTMORA_MIND_EMBED_QUERY_PREFIX") {
            let trimmed = raw_prefix.trim();
            if trimmed.is_empty()
                || trimmed.eq_ignore_ascii_case("none")
                || trimmed.eq_ignore_ascii_case("off")
            {
                core = core.with_query_prefix(None);
            } else {
                core = core.with_query_prefix(Some(raw_prefix));
            }
        }
        Self { core }
    }

    pub fn core_embedder(&self) -> &MemoryEmbedder {
        &self.core
    }

    pub fn is_local_hash(&self) -> bool {
        !self.core.is_enabled()
    }

    pub fn remote_enabled(&self) -> bool {
        self.core.is_enabled()
    }

    pub fn is_remote_enabled(&self) -> bool {
        self.core.is_enabled()
    }

    pub fn model_key(&self) -> &str {
        if self.core.is_enabled() {
            self.core.model_key()
        } else {
            LOCAL_EMBED_MODEL_KEY
        }
    }

    pub fn mode_label(&self) -> String {
        match self.core.model() {
            Some(m) if self.core.is_enabled() => format!("remote({m})"),
            _ => format!("local_dense_{LOCAL_EMBED_DIM}d"),
        }
    }

    /// Embed a document/item string.
    /// - Remote mode: fails open returning empty `Vec` on timeout/HTTP failure so we NEVER poison
    ///   remote-indexed tables with incompatible 256d local hash vectors.
    /// - Offline mode: returns deterministic 256d local dense vector.
    pub async fn embed(&self, text: &str) -> Vec<f32> {
        let clean = text.trim();
        if clean.is_empty() {
            return Vec::new();
        }
        if self.core.is_enabled() {
            self.core
                .embed_text_with_timeout(clean, Duration::from_secs(6))
                .await
                .unwrap_or_default()
        } else {
            embed_local(clean)
        }
    }

    /// Batch-embed multiple documents with chunked remote `/v1/embeddings` requests (16 items/batch).
    /// In remote mode, failed items return empty `Vec` (fail-open; healed later when embedder recovers)
    /// rather than poisoning vector tables with 256d hash vectors.
    pub async fn embed_batch(&self, texts: &[String]) -> Vec<Vec<f32>> {
        if texts.is_empty() {
            return Vec::new();
        }
        if !self.core.is_enabled() {
            return texts
                .iter()
                .map(|t| {
                    let c = t.trim();
                    if c.is_empty() {
                        Vec::new()
                    } else {
                        embed_local(c)
                    }
                })
                .collect();
        }

        let mut results: Vec<Vec<f32>> = vec![Vec::new(); texts.len()];
        let non_empty: Vec<(usize, String)> = texts
            .iter()
            .enumerate()
            .filter_map(|(i, t)| {
                let c = t.trim();
                (!c.is_empty()).then(|| (i, c.to_owned()))
            })
            .collect();

        for chunk in non_empty.chunks(16) {
            let batch_texts: Vec<String> = chunk.iter().map(|(_, t)| t.clone()).collect();
            match self
                .core
                .embed_batch_with_timeout(&batch_texts, Duration::from_secs(12))
                .await
            {
                Some(vecs) if vecs.len() == chunk.len() => {
                    for ((idx, _), vec) in chunk.iter().zip(vecs) {
                        results[*idx] = vec;
                    }
                }
                _ => {
                    // Single-item retry so one bad input doesn't discard a whole batch.
                    for (idx, text) in chunk {
                        if let Some(vec) = self
                            .core
                            .embed_text_with_timeout(text, Duration::from_secs(6))
                            .await
                        {
                            results[*idx] = vec;
                        }
                    }
                }
            }
        }
        results
    }

    /// Embed a search query using the shared asymmetric instruction prefix & LRU cache.
    pub async fn embed_query(&self, query: &str) -> Vec<f32> {
        let clean = query.trim();
        if clean.is_empty() {
            return Vec::new();
        }
        if self.core.is_enabled() {
            self.core
                .embed_query_with_timeout(clean, Duration::from_secs(6))
                .await
                .unwrap_or_default()
        } else {
            embed_local(clean)
        }
    }

    /// Fail-open query embedding bounded by `timeout`: returns `Some(vec)` immediately when offline/local
    /// or cached in the shared `MemoryEmbedder` LRU cache, `Some(vec)` on remote hit before deadline,
    /// or `None` on timeout/remote error so FTS5 still runs cleanly.
    pub async fn embed_query_with_timeout(
        &self,
        query: &str,
        timeout: Duration,
    ) -> Option<Vec<f32>> {
        let clean = query.trim();
        if clean.is_empty() {
            return None;
        }
        if !self.core.is_enabled() {
            return Some(embed_local(clean));
        }
        self.core.embed_query_with_timeout(clean, timeout).await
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
    astmora_core::memory::encode_vec_f32_le(vec)
}

pub fn decode_vec_bytes(bytes: &[u8]) -> Vec<f32> {
    astmora_core::memory::decode_vec_f32_le(bytes)
}
