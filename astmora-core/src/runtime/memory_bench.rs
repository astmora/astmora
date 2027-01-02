//! Automated quantitative benchmark suite for Astmora's native Agent Memory &
//! long-running runtime endurance (`astmora-core memory-bench`).
//!
//! Two execution modes:
//! 1. Default 0-Token Offline Endurance & Latency Suite (`run_memory_endurance_bench`):
//!    7 realistic on-disk WAL SQLite + `Runtime` scenarios measuring Hot->Archive bounded
//!    demotion, 5k+ record FTS5/Hybrid latency percentiles, stalled-embedder fail-open bounds,
//!    30-turn KV prefix SHA-256 invariance, 500-session/20k-telemetry churn hygiene, bi-temporal
//!    conflict + scope isolation, and noise-gated restart-idempotent session distillation.
//! 2. Optional `--live` Real-Model Cognitive Suite (`run_live_memory_cognitive_bench`):
//!    24 bilingual LongMemEval-style cases measuring live Embedding RRF lift vs FTS5 and real LLM
//!    distillation precision when `ASTMORA_EMBED_*` / `ASTMORA_LLM_*` env vars are set.

use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc, Mutex,
    },
    time::{Duration, Instant},
};

use async_trait::async_trait;
use chrono::Utc;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use tempfile::tempdir;
use tokio::{net::TcpListener, sync::watch};

use crate::{
    capability::CapabilityRegistry,
    domain::{
        open_shared_sqlite, AgentConfig, AgentStore, ArchiveStore, DataPaths, DomainError,
        HubTaskStore, NewHistoryEntry, NewKernelMetric, SessionEngine, SessionKind, SessionStore,
        TelemetryRetentionPolicy, TriggerMode, HUB_AGENT_ID, MAIN_SESSION_ID,
    },
    llm::{
        AcpCatalog, AcpRuntime, ApiLlmClient, CompletionRequest, CompletionResponse, EventSink,
        LlmClient, LlmError, MessageRole, ToolCall,
    },
    memory::{
        l2_normalize, MemoryEmbedder, MemoryHotBudget, MemoryKind, MemoryScope, MemoryStore,
        MemoryTier, MemoryWriteOptions,
    },
};

use super::{
    compact::CompactPolicy,
    context::EmergencyPrefixAnchor,
    distill::{DistillSkipReason, MemoryDistillConfig},
    engine::{Runtime, TurnRequest},
    extensions::MemoryScopeContext,
    tools::{allowed_memory_scopes, is_scope_allowed_for_agent},
};

const EMBED_DIM: usize = 256;

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub struct MemoryBenchConfig {
    pub scale_records: usize,
    pub query_iterations: usize,
    pub session_churn: usize,
    pub telemetry_rows: usize,
}

impl Default for MemoryBenchConfig {
    fn default() -> Self {
        Self {
            scale_records: 5_000,
            query_iterations: 200,
            session_churn: 500,
            telemetry_rows: 20_000,
        }
    }
}

impl MemoryBenchConfig {
    pub fn fast() -> Self {
        Self {
            scale_records: 200,
            query_iterations: 40,
            session_churn: 40,
            telemetry_rows: 1_500,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct MemoryBenchScenarioOutcome {
    pub id: String,
    pub name: String,
    pub passed: bool,
    pub duration_ms: u64,
    pub metrics: Value,
    pub detail: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct MemoryBenchReport {
    pub schema_version: u32,
    pub mode: String,
    pub all_passed: bool,
    pub passed_count: usize,
    pub total_count: usize,
    pub score: f64,
    pub total_duration_ms: u64,
    pub scenarios: Vec<MemoryBenchScenarioOutcome>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct LiveCaseOutcome {
    pub id: String,
    pub category: String,
    pub passed: bool,
    pub detail: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct LiveMemoryBenchReport {
    pub schema_version: u32,
    pub embedder_enabled: bool,
    pub embedder_model_key: String,
    pub llm_enabled: bool,
    pub total_cases: usize,
    pub all_passed: bool,
    pub fts5_recall_at_3: f64,
    pub hybrid_recall_at_3: f64,
    pub fts5_mrr: f64,
    pub hybrid_mrr: f64,
    pub fts5_p50_ms: f64,
    pub hybrid_p50_ms: f64,
    pub knowledge_update_accuracy: f64,
    pub abstention_false_positive_rate: f64,
    pub conflict_hint_accuracy: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub distill_precision: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub distill_noise_rate: Option<f64>,
    pub cases: Vec<LiveCaseOutcome>,
}

fn sha256_hex(text: &str) -> String {
    let mut h = Sha256::new();
    h.update(text.as_bytes());
    format!("{:x}", h.finalize())
}

fn percentile_ms(samples: &[f64], p: f64) -> f64 {
    if samples.is_empty() {
        return 0.0;
    }
    let mut sorted = samples.to_vec();
    sorted.sort_by(|a, b| a.total_cmp(b));
    let idx = (((sorted.len() - 1) as f64) * p).round() as usize;
    round2(sorted[idx.min(sorted.len() - 1)])
}

fn round2(v: f64) -> f64 {
    (v * 100.0).round() / 100.0
}

fn make_basis_vec(primary_dim: usize, secondary_dim: Option<usize>) -> Vec<f32> {
    let mut vec = vec![0.0_f32; EMBED_DIM];
    vec[primary_dim % EMBED_DIM] = 1.0;
    if let Some(sec) = secondary_dim {
        vec[sec % EMBED_DIM] += 0.35;
    }
    l2_normalize(&mut vec);
    vec
}

fn make_agent(
    id: &str,
    workspace: &std::path::Path,
    owned: Vec<String>,
    is_hub: bool,
) -> AgentConfig {
    let mut cfg = AgentConfig::default_hub();
    cfg.id = id.to_owned();
    cfg.name = format!("Bench {id}");
    cfg.is_hub = is_hub;
    cfg.model = Some("mock".into());
    cfg.engine = SessionEngine::Api;
    cfg.workspace = Some(workspace.display().to_string());
    cfg.owned_projects = owned;
    cfg.trigger = TriggerMode::EventOnly;
    cfg
}

/// Hermetic benchmark `DataPaths`: SQLite lives in `dir`, while the Vault root is pinned to
/// `<dir>/vault` so hot Markdown can never leak into the production Vault via env
/// `ASTMORA_VAULT_DIR`, `vault-config.json` or a registered workspace root.
fn pinned_bench_paths(dir: &std::path::Path) -> DataPaths {
    let vault = dir.join("vault");
    let _ = std::fs::create_dir_all(&vault);
    DataPaths::with_pinned_vault(dir, vault)
}

struct NoopLlm;

#[async_trait]
impl LlmClient for NoopLlm {
    async fn complete(
        &self,
        req: CompletionRequest,
        _events: Option<EventSink>,
        _cancel: Option<&mut watch::Receiver<bool>>,
    ) -> Result<CompletionResponse, LlmError> {
        Ok(CompletionResponse {
            id: "noop".into(),
            model: req.model,
            provider_id: "mock".into(),
            content: "ok".into(),
            ..Default::default()
        })
    }
}

/// Run the full 7-scenario offline quantitative Memory & Long-Running Endurance Benchmark.
pub async fn run_memory_endurance_bench(
    cfg: MemoryBenchConfig,
) -> Result<MemoryBenchReport, DomainError> {
    let started = Instant::now();
    let scenarios = vec![
        bench_1_hot_demotion_and_retention().await,
        bench_2_scale_recall_latency_and_semantic_lift(&cfg).await,
        bench_3_fail_open_stalled_embedder().await,
        bench_4_kv_prefix_invariance_30_turns().await,
        bench_5_endurance_session_churn_and_telemetry(&cfg).await,
        bench_6_bitemporal_conflict_and_scope_isolation().await,
        bench_7_distiller_precision_and_restart_watermark().await,
    ];

    let total_count = scenarios.len();
    let passed_count = scenarios.iter().filter(|s| s.passed).count();
    let score = if total_count == 0 {
        0.0
    } else {
        round2((passed_count as f64) * 100.0 / (total_count as f64))
    };

    Ok(MemoryBenchReport {
        schema_version: 1,
        mode: "offline_endurance".to_owned(),
        all_passed: passed_count == total_count,
        passed_count,
        total_count,
        score,
        total_duration_ms: started.elapsed().as_millis() as u64,
        scenarios,
    })
}

async fn bench_1_hot_demotion_and_retention() -> MemoryBenchScenarioOutcome {
    let started = Instant::now();
    let res: Result<(bool, Value, String), String> = (|| {
        let dir = tempdir().map_err(|e| e.to_string())?;
        let store =
            MemoryStore::open(pinned_bench_paths(dir.path())).map_err(|e| e.to_string())?;
        let scope = MemoryScope::parse("domain:bench-hot").map_err(|e| e.to_string())?;

        for i in 0..10 {
            store
                .write_memory_with_options(
                    &scope,
                    MemoryKind::Rule,
                    &format!("hot_pinned_rule_{i}: always run release verify before cutover"),
                    MemoryTier::Hot,
                    MemoryWriteOptions {
                        pinned: Some(true),
                        origin: Some("manual".into()),
                        ..Default::default()
                    },
                )
                .map_err(|e| e.to_string())?;
        }

        let mut liked_ids = Vec::new();
        for i in 0..30 {
            let rec = store
                .write_memory(
                    &scope,
                    MemoryKind::Fact,
                    &format!("hot_frequent_fact_{i}: deployment endpoint cluster shard {i}"),
                    MemoryTier::Hot,
                )
                .map_err(|e| e.to_string())?;
            liked_ids.push(rec.id);
        }
        store
            .touch_recall_hits(&liked_ids)
            .map_err(|e| e.to_string())?;
        store
            .touch_recall_hits(&liked_ids)
            .map_err(|e| e.to_string())?;

        for i in 0..460 {
            store
                .write_memory(
                    &scope,
                    MemoryKind::Fact,
                    &format!("hot_ordinary_fact_{i}: routine historical note bench_demote_tok_{i}"),
                    MemoryTier::Hot,
                )
                .map_err(|e| e.to_string())?;
        }

        let budget = MemoryHotBudget {
            max_hot_items_per_scope: 40,
            max_hot_chars_per_scope: 10_000,
            stale_demote_days: 30,
        };
        let _ = store
            .demote_scope_hot_overflow(&scope, &budget, None)
            .map_err(|e| e.to_string())?;

        let stats = store.stats().map_err(|e| e.to_string())?;
        let md = store.read_hot(&scope).map_err(|e| e.to_string())?;
        let final_hot_items = *stats
            .hot_items_by_scope
            .get("domain:bench-hot")
            .unwrap_or(&0);
        let final_hot_chars = md.chars().count();
        let pinned_kept = (0..10)
            .filter(|i| md.contains(&format!("hot_pinned_rule_{i}:")))
            .count();
        let frequent_kept = (0..30)
            .filter(|i| md.contains(&format!("hot_frequent_fact_{i}:")))
            .count();

        let sampled_recall = (0..50)
            .filter(|i| {
                let idx = i * 9;
                store
                    .recall_archived_hints(
                        &format!("bench_demote_tok_{idx}"),
                        Some(&["domain:bench-hot".to_owned()]),
                        3,
                    )
                    .map(|hits| !hits.is_empty())
                    .unwrap_or(false)
            })
            .count();

        let pinned_rate = (pinned_kept as f64) / 10.0;
        let frequent_rate = (frequent_kept as f64) / 30.0;
        let archive_recall_rate = (sampled_recall as f64) / 50.0;
        let demoted_count = stats.active_archive;
        let passed = final_hot_items == 40
            && final_hot_chars <= 10_000
            && (pinned_rate - 1.0).abs() < f64::EPSILON
            && frequent_kept >= 29
            && (archive_recall_rate - 1.0).abs() < f64::EPSILON
            && demoted_count >= 450;

        let metrics = json!({
            "total_written": 500,
            "final_hot_items": final_hot_items,
            "final_hot_chars": final_hot_chars,
            "demoted_archive_count": demoted_count,
            "pinned_retention_rate": pinned_rate,
            "frequent_retention_rate": frequent_rate,
            "demoted_archive_recall_rate": archive_recall_rate,
        });
        let detail = format!(
            "500 hot writes bounded to {final_hot_items} items / {final_hot_chars} chars, pinned={pinned_kept}/10, frequent={frequent_kept}/30, archive_recall={sampled_recall}/50"
        );
        Ok((passed, metrics, detail))
    })();

    match res {
        Ok((passed, metrics, detail)) => MemoryBenchScenarioOutcome {
            id: "hot_demotion_and_retention_90d".into(),
            name: "Hot 层防膨胀自动降冷与召回保持".into(),
            passed,
            duration_ms: started.elapsed().as_millis() as u64,
            metrics,
            detail,
        },
        Err(err) => MemoryBenchScenarioOutcome {
            id: "hot_demotion_and_retention_90d".into(),
            name: "Hot 层防膨胀自动降冷与召回保持".into(),
            passed: false,
            duration_ms: started.elapsed().as_millis() as u64,
            metrics: json!({}),
            detail: err,
        },
    }
}

async fn bench_2_scale_recall_latency_and_semantic_lift(
    cfg: &MemoryBenchConfig,
) -> MemoryBenchScenarioOutcome {
    let started = Instant::now();
    let res: Result<(bool, Value, String), String> = (|| {
        let dir = tempdir().map_err(|e| e.to_string())?;
        let store =
            MemoryStore::open(pinned_bench_paths(dir.path())).map_err(|e| e.to_string())?;
        let scope = MemoryScope::parse("domain:scale-eval").map_err(|e| e.to_string())?;
        let scopes = vec![scope.as_key()];
        let model_key = "bench-embed::bge-m3";
        let probes = 30usize;
        let filler_count = cfg.scale_records.saturating_sub(probes);

        for i in 0..filler_count {
            let rec = store
                .write_memory(
                    &scope,
                    if i % 5 == 0 {
                        MemoryKind::Rule
                    } else {
                        MemoryKind::Fact
                    },
                    &format!(
                        "filler_record_{i}: microservice node_{} uses grpc channel timeout {}ms on region_{}",
                        i % 97,
                        (i % 15) * 100 + 200,
                        i % 7
                    ),
                    MemoryTier::Archive,
                )
                .map_err(|e| e.to_string())?;
            let dim_a = i % 200;
            let dim_b = (i * 7 + 13) % 200;
            store
                .upsert_vector(&rec.id, model_key, &make_basis_vec(dim_a, Some(dim_b)))
                .map_err(|e| e.to_string())?;
        }

        let mut probe_targets = Vec::with_capacity(probes);
        for k in 0..probes {
            let rec = store
                .write_memory(
                    &scope,
                    MemoryKind::Fact,
                    &format!(
                        "canary_target_{k}: pgbouncer session pooler ceiling set to {}",
                        30 + k
                    ),
                    MemoryTier::Archive,
                )
                .map_err(|e| e.to_string())?;
            let vec = make_basis_vec(200 + k, None);
            store
                .upsert_vector(&rec.id, model_key, &vec)
                .map_err(|e| e.to_string())?;
            probe_targets.push((k, rec.id, vec));
        }

        let mut fts_lat_ms = Vec::with_capacity(cfg.query_iterations);
        let mut hyb_lat_ms = Vec::with_capacity(cfg.query_iterations);
        for i in 0..cfg.query_iterations {
            let lex_q = format!("microservice node_{} timeout", i % 97);
            let t0 = Instant::now();
            let _ = store
                .recall(&lex_q, Some(&scopes), 5)
                .map_err(|e| e.to_string())?;
            fts_lat_ms.push(t0.elapsed().as_secs_f64() * 1000.0);

            let (k, _, ref qvec) = probe_targets[i % probes];
            let hyb_q = format!("并发池参数编号 {k} 应当调整为何值");
            let t1 = Instant::now();
            let _ = store
                .recall_hybrid(&hyb_q, Some((model_key, qvec)), Some(&scopes), false, 5)
                .map_err(|e| e.to_string())?;
            hyb_lat_ms.push(t1.elapsed().as_secs_f64() * 1000.0);
        }

        let mut fts_hits_at_3 = 0usize;
        let mut hyb_hits_at_3 = 0usize;
        for (k, expected_id, qvec) in &probe_targets {
            // Zero lexical overlap query against canary target.
            let q = format!("请问第{k}号后端高可用指标建议怎么看");
            let fts_res = store
                .recall(&q, Some(&scopes), 3)
                .map_err(|e| e.to_string())?;
            if fts_res.iter().any(|r| &r.id == expected_id) {
                fts_hits_at_3 += 1;
            }
            let hyb_res = store
                .recall_hybrid(&q, Some((model_key, qvec)), Some(&scopes), false, 3)
                .map_err(|e| e.to_string())?;
            if hyb_res.iter().any(|r| &r.id == expected_id) {
                hyb_hits_at_3 += 1;
            }
        }

        let fts_p50 = percentile_ms(&fts_lat_ms, 0.50);
        let fts_p95 = percentile_ms(&fts_lat_ms, 0.95);
        let fts_p99 = percentile_ms(&fts_lat_ms, 0.99);
        let hyb_p50 = percentile_ms(&hyb_lat_ms, 0.50);
        let hyb_p95 = percentile_ms(&hyb_lat_ms, 0.95);
        let hyb_p99 = percentile_ms(&hyb_lat_ms, 0.99);
        let fts_recall_3 = round2((fts_hits_at_3 as f64) / (probes as f64));
        let hyb_recall_3 = round2((hyb_hits_at_3 as f64) / (probes as f64));

        let passed = hyb_recall_3 >= 0.99 && fts_p99 < 50.0 && hyb_p99 < 120.0;
        let metrics = json!({
            "scale_records": filler_count + probes,
            "vector_dim": EMBED_DIM,
            "query_iterations": cfg.query_iterations,
            "fts5_p50_ms": fts_p50,
            "fts5_p95_ms": fts_p95,
            "fts5_p99_ms": fts_p99,
            "hybrid_p50_ms": hyb_p50,
            "hybrid_p95_ms": hyb_p95,
            "hybrid_p99_ms": hyb_p99,
            "fts5_paraphrase_recall_at_3": fts_recall_3,
            "hybrid_paraphrase_recall_at_3": hyb_recall_3,
        });
        let detail = format!(
            "{} records: FTS5 P50={fts_p50}ms/P99={fts_p99}ms, Hybrid P50={hyb_p50}ms/P99={hyb_p99}ms, Paraphrase Recall@3: {fts_recall_3} -> {hyb_recall_3}",
            filler_count + probes
        );
        Ok((passed, metrics, detail))
    })();

    match res {
        Ok((passed, metrics, detail)) => MemoryBenchScenarioOutcome {
            id: "large_scale_recall_latency_and_semantic_lift".into(),
            name: "大规模检索延迟分位与零字面重合语义增益".into(),
            passed,
            duration_ms: started.elapsed().as_millis() as u64,
            metrics,
            detail,
        },
        Err(err) => MemoryBenchScenarioOutcome {
            id: "large_scale_recall_latency_and_semantic_lift".into(),
            name: "大规模检索延迟分位与零字面重合语义增益".into(),
            passed: false,
            duration_ms: started.elapsed().as_millis() as u64,
            metrics: json!({}),
            detail: err,
        },
    }
}

async fn bench_3_fail_open_stalled_embedder() -> MemoryBenchScenarioOutcome {
    let started = Instant::now();
    let res: Result<(bool, Value, String), String> = async {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .map_err(|e| e.to_string())?;
        let addr = listener.local_addr().map_err(|e| e.to_string())?;
        let server_task = tokio::spawn(async move {
            while let Ok((socket, _)) = listener.accept().await {
                tokio::spawn(async move {
                    tokio::time::sleep(Duration::from_millis(2_000)).await;
                    drop(socket);
                });
            }
        });

        let dir = tempdir().map_err(|e| e.to_string())?;
        let ws = dir.path().join("ws");
        std::fs::create_dir_all(&ws).map_err(|e| e.to_string())?;
        let paths = pinned_bench_paths(dir.path());
        let agents = AgentStore::new(paths.clone());
        let hub_cfg = make_agent(HUB_AGENT_ID, &ws, vec![], true);
        agents.create(hub_cfg.clone()).map_err(|e| e.to_string())?;
        let sessions = SessionStore::new(paths.clone());
        let archive = ArchiveStore::open(paths.db_path()).map_err(|e| e.to_string())?;
        let memory = MemoryStore::open(paths.clone()).map_err(|e| e.to_string())?;
        let tasks = HubTaskStore::open(paths.clone()).map_err(|e| e.to_string())?;
        let caps = CapabilityRegistry::new(dir.path().join("caps"));

        memory
            .write_memory(
                &MemoryScope::User,
                MemoryKind::Rule,
                "stalled_fallback_token fail-open pre-turn FTS5 must still serve timely hints",
                MemoryTier::Archive,
            )
            .map_err(|e| e.to_string())?;

        let runtime = Runtime::with_custom_client(
            Arc::new(NoopLlm),
            AcpRuntime::new(AcpCatalog::default()),
            "mock",
            agents,
            sessions,
            archive,
            memory,
            tasks,
            caps,
            CompactPolicy::default(),
            &ws,
        );
        runtime.set_memory_embedder(MemoryEmbedder::new(
            format!("http://{addr}/v1"),
            "stalled-model",
            None,
        ));

        let scope_ctx = MemoryScopeContext {
            agent_id: HUB_AGENT_ID.to_owned(),
            is_hub: true,
            workspace: Some(ws.display().to_string()),
            owned_projects: Vec::new(),
            device_id: None,
            session_id: MAIN_SESSION_ID.to_owned(),
            skills: Vec::new(),
        };

        let mut samples = Vec::new();
        let mut ok_hits = 0usize;
        for _ in 0..5 {
            let t0 = Instant::now();
            let (note, _reported_ms, count) = runtime
                .load_pre_turn_recall_with_stats(&hub_cfg, &scope_ctx, "stalled_fallback_token check")
                .await;
            let wall_ms = t0.elapsed().as_secs_f64() * 1000.0;
            samples.push(wall_ms);
            if count >= 1
                && note
                    .as_deref()
                    .is_some_and(|n| n.contains("stalled_fallback_token"))
            {
                ok_hits += 1;
            }
        }
        server_task.abort();

        let p50_ms = percentile_ms(&samples, 0.50);
        let max_ms = percentile_ms(&samples, 1.0);
        let hit_rate = (ok_hits as f64) / 5.0;
        let passed = (hit_rate - 1.0).abs() < f64::EPSILON && max_ms <= 450.0;
        let metrics = json!({
            "attempts": 5,
            "fail_open_hit_rate": hit_rate,
            "p50_ms": p50_ms,
            "max_ms": max_ms,
        });
        let detail = format!(
            "5 attempts against 2000ms stalled embedder: FTS5 hit_rate={hit_rate}, p50={p50_ms}ms, max={max_ms}ms"
        );
        Ok((passed, metrics, detail))
    }
    .await;

    match res {
        Ok((passed, metrics, detail)) => MemoryBenchScenarioOutcome {
            id: "fail_open_stalled_embedder_latency_cap".into(),
            name: "Embedder 挂死场景 Fail-Open 延迟封顶与 FTS5 兜底".into(),
            passed,
            duration_ms: started.elapsed().as_millis() as u64,
            metrics,
            detail,
        },
        Err(err) => MemoryBenchScenarioOutcome {
            id: "fail_open_stalled_embedder_latency_cap".into(),
            name: "Embedder 挂死场景 Fail-Open 延迟封顶与 FTS5 兜底".into(),
            passed: false,
            duration_ms: started.elapsed().as_millis() as u64,
            metrics: json!({}),
            detail: err,
        },
    }
}

async fn bench_4_kv_prefix_invariance_30_turns() -> MemoryBenchScenarioOutcome {
    let started = Instant::now();
    let res: Result<(bool, Value, String), String> = async {
        struct ScriptCaptureLlm {
            requests: Mutex<Vec<CompletionRequest>>,
            step: AtomicUsize,
        }

        #[async_trait]
        impl LlmClient for ScriptCaptureLlm {
            async fn complete(
                &self,
                req: CompletionRequest,
                _events: Option<EventSink>,
                _cancel: Option<&mut watch::Receiver<bool>>,
            ) -> Result<CompletionResponse, LlmError> {
                self.requests.lock().unwrap().push(req.clone());
                let is_post_tool = req
                    .messages
                    .last()
                    .is_some_and(|m| m.role == MessageRole::Tool);
                let n = self.step.fetch_add(1, Ordering::SeqCst);

                // Trigger mid-conversation memory writes on turns 3, 7, 12, 18, 25.
                if !is_post_tool && matches!(n, 3 | 8 | 14 | 21 | 29) {
                    return Ok(CompletionResponse {
                        id: format!("mw-{n}"),
                        model: "mock".into(),
                        provider_id: "mock".into(),
                        tool_calls: vec![ToolCall {
                            id: format!("tc-kv-{n}"),
                            name: "memory_write".into(),
                            arguments: json!({
                                "scope": "domain:bench-kv",
                                "kind": "fact",
                                "tier": "hot",
                                "content": format!("kv_prefix_fact_{n}: deploy worker port {}", 7000 + n),
                            }),
                        }],
                        ..Default::default()
                    });
                }
                Ok(CompletionResponse {
                    id: format!("resp-{n}"),
                    model: "mock".into(),
                    provider_id: "mock".into(),
                    content: format!("Ack step {n}"),
                    ..Default::default()
                })
            }
        }

        let dir = tempdir().map_err(|e| e.to_string())?;
        let ws = dir.path().join("ws");
        std::fs::create_dir_all(&ws).map_err(|e| e.to_string())?;
        let paths = pinned_bench_paths(dir.path());
        let agents = AgentStore::new(paths.clone());
        agents
            .create(make_agent(
                HUB_AGENT_ID,
                &ws,
                vec!["bench-kv".to_owned()],
                true,
            ))
            .map_err(|e| e.to_string())?;
        let sessions = SessionStore::new(paths.clone());
        sessions
            .load_or_create_main(HUB_AGENT_ID)
            .await
            .map_err(|e| e.to_string())?;
        sessions
            .activate_tool_groups(HUB_AGENT_ID, MAIN_SESSION_ID, &["memory".into()])
            .await
            .map_err(|e| e.to_string())?;
        let archive = ArchiveStore::open_in_memory().map_err(|e| e.to_string())?;
        let memory = MemoryStore::open_in_memory(paths.clone()).map_err(|e| e.to_string())?;
        let tasks = HubTaskStore::open_in_memory(paths.clone()).map_err(|e| e.to_string())?;
        let caps = CapabilityRegistry::new(dir.path().join("caps"));

        for i in 0..5 {
            memory
                .write_memory(
                    &MemoryScope::User,
                    MemoryKind::Fact,
                    &format!("kv_archive_cue_{i}: long term archive rule number {i}"),
                    MemoryTier::Archive,
                )
                .map_err(|e| e.to_string())?;
        }

        let llm = Arc::new(ScriptCaptureLlm {
            requests: Mutex::new(Vec::new()),
            step: AtomicUsize::new(0),
        });
        let runtime = Runtime::with_custom_client(
            llm.clone(),
            AcpRuntime::new(AcpCatalog::default()),
            "mock",
            agents,
            sessions,
            archive,
            memory,
            tasks,
            caps,
            CompactPolicy::default(),
            &ws,
        );

        for t in 0..30 {
            let msg = if t % 6 == 0 {
                format!("turn {t} check kv_archive_cue_{}", (t / 6) % 5)
            } else {
                format!("turn {t} proceed with engineering work")
            };
            runtime
                .run_turn(
                    TurnRequest {
                        agent_id: HUB_AGENT_ID.into(),
                        session_id: MAIN_SESSION_ID.into(),
                        message: msg,
                        images: vec![],
                        model_override: None,
                    },
                    None,
                )
                .await
                .map_err(|e| e.to_string())?;
        }

        let reqs = llm.requests.lock().unwrap();
        let baseline_hash = sha256_hex(&reqs[0].messages[0].content);
        let mut sys_mutations = 0usize;
        let mut prefix_matches = 0usize;
        let transitions = reqs.len().saturating_sub(1);
        for idx in 1..reqs.len() {
            let h = sha256_hex(&reqs[idx].messages[0].content);
            if h != baseline_hash {
                sys_mutations += 1;
            }
            let prev = &reqs[idx - 1].messages;
            let curr = &reqs[idx].messages;
            if curr.len() >= prev.len() && curr[..prev.len()] == prev[..] {
                prefix_matches += 1;
            }
        }
        let last_msgs = &reqs.last().unwrap().messages;
        let delta_injections = last_msgs
            .iter()
            .filter(|m| m.role == MessageRole::User && m.content.contains("<memory-delta>"))
            .count();
        let archived_recalls = last_msgs
            .iter()
            .filter(|m| m.role == MessageRole::User && m.content.contains("<memory-recall>"))
            .count();

        let reuse_rate = if transitions == 0 {
            1.0
        } else {
            (prefix_matches as f64) / (transitions as f64)
        };
        let passed =
            sys_mutations == 0 && (reuse_rate - 1.0).abs() < f64::EPSILON && delta_injections >= 4;

        let metrics = json!({
            "turns": 30,
            "llm_requests": reqs.len(),
            "system_prompt_mutations": sys_mutations,
            "prefix_reuse_rate": reuse_rate,
            "delta_injections": delta_injections,
            "archived_recalls": archived_recalls,
        });
        let detail = format!(
            "30 turns ({} LLM reqs): messages[0] SHA-256 mutations={sys_mutations}, exact prefix_reuse={reuse_rate}, <memory-delta>={delta_injections}, <memory-recall>={archived_recalls}",
            reqs.len()
        );
        Ok((passed, metrics, detail))
    }
    .await;

    match res {
        Ok((passed, metrics, detail)) => MemoryBenchScenarioOutcome {
            id: "kv_prefix_invariance_30_turns".into(),
            name: "30 轮增量记忆写入下 KV 前缀字节级零抖动".into(),
            passed,
            duration_ms: started.elapsed().as_millis() as u64,
            metrics,
            detail,
        },
        Err(err) => MemoryBenchScenarioOutcome {
            id: "kv_prefix_invariance_30_turns".into(),
            name: "30 轮增量记忆写入下 KV 前缀字节级零抖动".into(),
            passed: false,
            duration_ms: started.elapsed().as_millis() as u64,
            metrics: json!({}),
            detail: err,
        },
    }
}

async fn bench_5_endurance_session_churn_and_telemetry(
    cfg: &MemoryBenchConfig,
) -> MemoryBenchScenarioOutcome {
    let started = Instant::now();
    let res: Result<(bool, Value, String), String> = async {
        let dir = tempdir().map_err(|e| e.to_string())?;
        let ws = dir.path().join("ws");
        std::fs::create_dir_all(&ws).map_err(|e| e.to_string())?;
        let paths = pinned_bench_paths(dir.path());
        let shared = open_shared_sqlite(paths.db_path()).map_err(|e| e.to_string())?;
        let agents = AgentStore::new(paths.clone());
        agents
            .create(make_agent(HUB_AGENT_ID, &ws, vec![], true))
            .map_err(|e| e.to_string())?;
        let sessions = SessionStore::new(paths.clone());
        let archive = ArchiveStore::from_shared(shared.clone()).map_err(|e| e.to_string())?;
        let memory =
            MemoryStore::from_shared(paths.clone(), shared.clone()).map_err(|e| e.to_string())?;
        let tasks =
            HubTaskStore::from_shared(paths.clone(), shared.clone()).map_err(|e| e.to_string())?;
        let caps = CapabilityRegistry::new(dir.path().join("caps"));

        let runtime = Runtime::with_custom_client(
            Arc::new(NoopLlm),
            AcpRuntime::new(AcpCatalog::default()),
            "mock",
            agents,
            sessions.clone(),
            archive.clone(),
            memory.clone(),
            tasks,
            caps,
            CompactPolicy::default(),
            &ws,
        );

        // 1. Seed durable chat_history (100) + durable memory_records (50).
        for i in 0..100 {
            archive
                .append(&NewHistoryEntry {
                    agent_id: HUB_AGENT_ID,
                    session_id: MAIN_SESSION_ID,
                    session_kind: SessionKind::Main,
                    role: MessageRole::User,
                    content: &format!("durable_chat_row_{i}"),
                    thinking: None,
                    tool_calls: &[],
                    tool_call_id: None,
                    tool_name: None,
                    tool_path: None,
                    created_at: Utc::now(),
                })
                .map_err(|e| e.to_string())?;
        }
        for i in 0..50 {
            memory
                .write_memory(
                    &MemoryScope::User,
                    MemoryKind::Fact,
                    &format!("durable_mem_row_{i}"),
                    MemoryTier::Archive,
                )
                .map_err(|e| e.to_string())?;
        }

        // 2. Churn N non-main sessions through open -> steer -> prefix anchor -> close_session.
        for i in 0..cfg.session_churn {
            let sid = format!("fork-churn-{i}");
            let mut hs = crate::domain::HotSession::new_main(HUB_AGENT_ID);
            hs.id = sid.clone();
            hs.kind = SessionKind::Fork;
            sessions.create(&hs).await.map_err(|e| e.to_string())?;
            runtime.steer(HUB_AGENT_ID, &sid, "churn steer", vec![]);
            runtime.store_prefix_anchor(
                HUB_AGENT_ID,
                &sid,
                Some(EmergencyPrefixAnchor {
                    session_watermark_seq: 1,
                    prune_upto_seq: 1,
                    drop_before_seq: None,
                    preserve_first_user_seq: None,
                    preserve_recent_reads: true,
                }),
            );
            runtime
                .close_session(HUB_AGENT_ID, &sid)
                .await
                .map_err(|e| e.to_string())?;
        }

        // 3. Inject 200 ghost/deleted-agent orphan entries across in-memory maps.
        for i in 0..200 {
            let ghost_a = format!("ghost-agent-{i}");
            let ghost_s = format!("ghost-sid-{i}");
            runtime.steer(&ghost_a, &ghost_s, "ghost steer", vec![]);
            runtime.store_prefix_anchor(
                &ghost_a,
                &ghost_s,
                Some(EmergencyPrefixAnchor {
                    session_watermark_seq: 1,
                    prune_upto_seq: 1,
                    drop_before_seq: None,
                    preserve_first_user_seq: None,
                    preserve_recent_reads: true,
                }),
            );
        }

        // 4. Bulk insert telemetry rows inside explicit SQLite transactions.
        {
            let mut guard = shared.lock().unwrap();
            let now_iso = Utc::now().to_rfc3339();
            let tx = guard.transaction().map_err(|e| e.to_string())?;
            {
                let mut stmt = tx
                    .prepare(
                        "INSERT INTO run_events (agent_id, session_id, kind, payload_json, created_at)
                         VALUES ('intelligence-hub', 'main', 'trace', '{}', ?1)",
                    )
                    .map_err(|e| e.to_string())?;
                for _ in 0..cfg.telemetry_rows {
                    stmt.execute([&now_iso]).map_err(|e| e.to_string())?;
                }
            }
            {
                let mut stmt = tx
                    .prepare(
                        "INSERT INTO kernel_metrics (agent_id, session_id, session_kind, engine, model, prompt_tokens, completion_tokens, cached_tokens, cache_hit_ratio, total_ms, tool_calls, tool_errors, edit_mismatches, doom_loop_hits, retries, mind_recall_ms, mind_hits, outcome, error_summary, created_at)
                         VALUES ('intelligence-hub', 'main', 'main', 'api', 'mock', 100, 20, 80, 0.8, 50, 0, 0, 0, 0, 0, 1, 0, 'ok', '', ?1)",
                    )
                    .map_err(|e| e.to_string())?;
                for _ in 0..(cfg.telemetry_rows / 4) {
                    stmt.execute([&now_iso]).map_err(|e| e.to_string())?;
                }
            }
            tx.commit().map_err(|e| e.to_string())?;
        }
        // Record one typed metric via API too so NewKernelMetric stays exercised.
        let _ = archive.record_kernel_metric(&NewKernelMetric {
            agent_id: HUB_AGENT_ID,
            session_id: MAIN_SESSION_ID,
            session_kind: SessionKind::Main,
            engine: "api",
            model: "mock",
            prompt_tokens: 100,
            completion_tokens: 20,
            cached_tokens: 80,
            total_ms: 50,
            tool_calls: 0,
            tool_errors: 0,
            edit_mismatches: 0,
            doom_loop_hits: 0,
            retries: 0,
            mind_recall_ms: 1,
            mind_hits: 0,
            outcome: "ok",
            error_summary: "",
        });

        let wal_path = PathBuf::from(format!("{}-wal", paths.db_path().display()));
        let wal_before = std::fs::metadata(&wal_path).map(|m| m.len()).unwrap_or(0);

        let maint = runtime
            .run_endurance_maintenance()
            .await
            .map_err(|e| e.to_string())?;
        let prune = archive
            .prune_telemetry(&TelemetryRetentionPolicy {
                max_run_events: 1_000,
                max_llm_call_logs: 1_000,
                max_kernel_metrics: 1_000,
                max_trace_spans: 1_000,
                retention_days: 30,
                kernel_metrics_retention_days: 90,
            })
            .map_err(|e| e.to_string())?;
        let second_sweep = runtime.sweep_stale_in_memory_state();
        let wal_after = std::fs::metadata(&wal_path).map(|m| m.len()).unwrap_or(0);

        let durable_chat = archive
            .list_session_history(HUB_AGENT_ID, Some(MAIN_SESSION_ID), 200, None)
            .map_err(|e| e.to_string())?
            .len();
        let mem_stats = memory.stats().map_err(|e| e.to_string())?;
        let durable_mem = mem_stats.active_hot + mem_stats.active_archive;

        let swept_orphans = maint.sweep.steering_queues_removed + maint.sweep.prefix_anchors_removed;
        let residual_leaked_keys = second_sweep.total_removed();
        let expected_pruned_events = cfg.telemetry_rows.saturating_sub(1_000);
        let passed = swept_orphans >= 400
            && residual_leaked_keys == 0
            && prune.run_events_deleted == expected_pruned_events
            && prune.wal_checkpointed
            && durable_chat == 100
            && durable_mem == 50;

        let metrics = json!({
            "session_churn": cfg.session_churn,
            "telemetry_rows_inserted": cfg.telemetry_rows,
            "swept_ghost_entries": swept_orphans,
            "residual_leaked_keys": residual_leaked_keys,
            "run_events_pruned": prune.run_events_deleted,
            "kernel_metrics_pruned": prune.kernel_metrics_deleted,
            "wal_bytes_before": wal_before,
            "wal_bytes_after": wal_after,
            "durable_chat_preserved": durable_chat,
            "durable_memory_preserved": durable_mem,
        });
        let detail = format!(
            "churn={}, pruned run_events={}, swept_orphans={swept_orphans}, residual_leaked={residual_leaked_keys}, chat={durable_chat}/100, mem={durable_mem}/50",
            cfg.session_churn, prune.run_events_deleted
        );
        Ok((passed, metrics, detail))
    }
    .await;

    match res {
        Ok((passed, metrics, detail)) => MemoryBenchScenarioOutcome {
            id: "endurance_session_churn_and_telemetry_hygiene".into(),
            name: "高周转会话零死键残留与海量遥测无损裁剪".into(),
            passed,
            duration_ms: started.elapsed().as_millis() as u64,
            metrics,
            detail,
        },
        Err(err) => MemoryBenchScenarioOutcome {
            id: "endurance_session_churn_and_telemetry_hygiene".into(),
            name: "高周转会话零死键残留与海量遥测无损裁剪".into(),
            passed: false,
            duration_ms: started.elapsed().as_millis() as u64,
            metrics: json!({}),
            detail: err,
        },
    }
}

async fn bench_6_bitemporal_conflict_and_scope_isolation() -> MemoryBenchScenarioOutcome {
    let started = Instant::now();
    let res: Result<(bool, Value, String), String> = (|| {
        let dir = tempdir().map_err(|e| e.to_string())?;
        let ws = dir.path().join("ws");
        let store =
            MemoryStore::open(pinned_bench_paths(dir.path())).map_err(|e| e.to_string())?;

        // Part A: 20 sequential v1 -> v2 -> v3 chains with conflict detection before supersede.
        let mut conflict_hits = 0usize;
        let mut latest_ok = 0usize;
        let mut stale_leaks = 0usize;
        let mut hist_ok = 0usize;
        let chains = 20usize;

        for i in 0..chains {
            let scope =
                MemoryScope::parse(&format!("domain:svc-{i}")).map_err(|e| e.to_string())?;
            let scopes = vec![scope.as_key()];
            let v1 = store
                .write_memory(
                    &scope,
                    MemoryKind::Fact,
                    &format!(
                        "service svc_{i} HTTP endpoint listens on staging port {}",
                        3100 + i
                    ),
                    MemoryTier::Hot,
                )
                .map_err(|e| e.to_string())?;

            let v2_text = format!(
                "service svc_{i} HTTP endpoint moved to staging port {}",
                4100 + i
            );
            let sim1 = store
                .find_similar_active(&scope, &v2_text, None, None, 3)
                .map_err(|e| e.to_string())?;
            if sim1.iter().any(|h| h.id == v1.id) {
                conflict_hits += 1;
            }
            let (v2, _, _) = store
                .write_memory_with_options(
                    &scope,
                    MemoryKind::Fact,
                    &v2_text,
                    MemoryTier::Hot,
                    MemoryWriteOptions {
                        supersede_id: Some(v1.id.clone()),
                        ..Default::default()
                    },
                )
                .map_err(|e| e.to_string())?;

            let v3_text = format!(
                "service svc_{i} HTTP endpoint now runs on production port {}",
                8100 + i
            );
            let sim2 = store
                .find_similar_active(&scope, &v3_text, None, None, 3)
                .map_err(|e| e.to_string())?;
            if sim2.iter().any(|h| h.id == v2.id) {
                conflict_hits += 1;
            }
            let (v3, _, _) = store
                .write_memory_with_options(
                    &scope,
                    MemoryKind::Fact,
                    &v3_text,
                    MemoryTier::Hot,
                    MemoryWriteOptions {
                        supersede_id: Some(v2.id.clone()),
                        ..Default::default()
                    },
                )
                .map_err(|e| e.to_string())?;

            let active = store
                .recall(&format!("service svc_{i} endpoint port"), Some(&scopes), 5)
                .map_err(|e| e.to_string())?;
            if active.len() == 1 && active[0].id == v3.id {
                latest_ok += 1;
            } else {
                stale_leaks += 1;
            }

            let hist = store
                .recall_with_options(
                    &format!("service svc_{i} endpoint port"),
                    Some(&scopes),
                    true,
                    10,
                )
                .map_err(|e| e.to_string())?;
            let has_v1_ptr = hist
                .iter()
                .any(|r| r.id == v1.id && r.superseded_by.as_deref() == Some(v2.id.as_str()));
            let has_v2_ptr = hist
                .iter()
                .any(|r| r.id == v2.id && r.superseded_by.as_deref() == Some(v3.id.as_str()));
            if hist.len() == 3 && has_v1_ptr && has_v2_ptr {
                hist_ok += 1;
            }
        }

        // Part B: 100 cross-agent & foreign-domain isolation checks across 5 isolated agents.
        let mut isolated_agents = Vec::new();
        let mut secret_ids = Vec::new();
        for a in 0..5 {
            let aid = format!("iso-agent-{a}");
            let proj = format!("proj-{a}");
            isolated_agents.push(make_agent(&aid, &ws, vec![proj.clone()], false));
            let s_agent = MemoryScope::parse(&format!("agent:{aid}")).map_err(|e| e.to_string())?;
            let r = store
                .write_memory(
                    &s_agent,
                    MemoryKind::Fact,
                    &format!("secret token for {aid}"),
                    MemoryTier::Hot,
                )
                .map_err(|e| e.to_string())?;
            secret_ids.push(r.id);
        }

        let mut blocked = 0usize;
        let attempts = 100usize;
        for step in 0..attempts {
            let attacker = &isolated_agents[step % 5];
            let victim_idx = (step % 4 + 1 + (step % 5)) % 5;
            let victim_agent_scope = format!("agent:iso-agent-{victim_idx}");
            let victim_dom_scope = format!("domain:proj-{victim_idx}");
            let check_scope = if step % 2 == 0 {
                &victim_agent_scope
            } else {
                &victim_dom_scope
            };

            let read_denied = allowed_memory_scopes(attacker, Some(check_scope)).is_err();
            let parsed = MemoryScope::parse(check_scope).map_err(|e| e.to_string())?;
            let write_denied = !is_scope_allowed_for_agent(attacker, &parsed);
            let allowed = allowed_memory_scopes(attacker, None).unwrap();
            let forget_denied = store
                .forget_memory(&secret_ids[victim_idx], allowed.as_deref())
                .is_err();
            if read_denied && write_denied && forget_denied {
                blocked += 1;
            }
        }

        let conflict_rate = (conflict_hits as f64) / ((chains * 2) as f64);
        let latest_acc = (latest_ok as f64) / (chains as f64);
        let stale_rate = (stale_leaks as f64) / (chains as f64);
        let hist_acc = (hist_ok as f64) / (chains as f64);
        let blocked_rate = (blocked as f64) / (attempts as f64);
        let passed = (conflict_rate - 1.0).abs() < f64::EPSILON
            && (latest_acc - 1.0).abs() < f64::EPSILON
            && stale_rate == 0.0
            && (hist_acc - 1.0).abs() < f64::EPSILON
            && (blocked_rate - 1.0).abs() < f64::EPSILON;

        let metrics = json!({
            "chains": chains,
            "conflict_hint_rate": conflict_rate,
            "latest_fact_accuracy": latest_acc,
            "stale_leak_rate": stale_rate,
            "historical_chain_accuracy": hist_acc,
            "security_attempts": attempts,
            "unauthorized_blocked_rate": blocked_rate,
        });
        let detail = format!(
            "{chains} v1->v2->v3 chains: conflict_hint={conflict_rate}, latest={latest_acc}, stale_leak={stale_rate}, history={hist_acc}; {blocked}/{attempts} cross-scope attacks blocked"
        );
        Ok((passed, metrics, detail))
    })();

    match res {
        Ok((passed, metrics, detail)) => MemoryBenchScenarioOutcome {
            id: "bitemporal_conflict_detection_and_scope_isolation".into(),
            name: "双时态版本演进零旧值污染与越权隔离".into(),
            passed,
            duration_ms: started.elapsed().as_millis() as u64,
            metrics,
            detail,
        },
        Err(err) => MemoryBenchScenarioOutcome {
            id: "bitemporal_conflict_detection_and_scope_isolation".into(),
            name: "双时态版本演进零旧值污染与越权隔离".into(),
            passed: false,
            duration_ms: started.elapsed().as_millis() as u64,
            metrics: json!({}),
            detail: err,
        },
    }
}

async fn bench_7_distiller_precision_and_restart_watermark() -> MemoryBenchScenarioOutcome {
    let started = Instant::now();
    let res: Result<(bool, Value, String), String> = async {
        struct BenchDistillLlm {
            calls: AtomicUsize,
        }

        #[async_trait]
        impl LlmClient for BenchDistillLlm {
            async fn complete(
                &self,
                req: CompletionRequest,
                _events: Option<EventSink>,
                _cancel: Option<&mut watch::Receiver<bool>>,
            ) -> Result<CompletionResponse, LlmError> {
                if req.window_id.as_deref() == Some("distill:main") {
                    let n = self.calls.fetch_add(1, Ordering::SeqCst);
                    let payload = json!({
                        "operations": [
                            {
                                "action": "add",
                                "scope": "domain:bench-distill",
                                "kind": "rule",
                                "tier": "hot",
                                "confidence": 0.94,
                                "content": format!("distill_bench_valid_{n}: always verify release build with cargo check")
                            },
                            {
                                "action": "add",
                                "scope": "domain:bench-distill",
                                "kind": "fact",
                                "tier": "hot",
                                "confidence": 0.95,
                                "content": "test result: ok. 371 passed; 0 failed"
                            },
                            {
                                "action": "add",
                                "scope": "domain:bench-distill",
                                "kind": "fact",
                                "tier": "hot",
                                "confidence": 0.95,
                                "content": "command exited with code 0 after cargo build"
                            },
                            {
                                "action": "add",
                                "scope": "domain:bench-distill",
                                "kind": "fact",
                                "tier": "hot",
                                "confidence": 0.40,
                                "content": "low confidence transient guess should drop"
                            },
                            {
                                "action": "add",
                                "scope": "agent:forbidden-other",
                                "kind": "fact",
                                "tier": "hot",
                                "confidence": 0.95,
                                "content": "cross agent unauthorized distill op must fail"
                            },
                            {
                                "action": "add",
                                "scope": "domain:bench-distill",
                                "kind": "fact",
                                "tier": "hot",
                                "confidence": 0.95,
                                "content": "tiny"
                            }
                        ]
                    });
                    return Ok(CompletionResponse {
                        id: format!("distill-{n}"),
                        model: "mock".into(),
                        provider_id: "mock".into(),
                        content: payload.to_string(),
                        ..Default::default()
                    });
                }
                Ok(CompletionResponse {
                    id: "chat".into(),
                    model: "mock".into(),
                    provider_id: "mock".into(),
                    content: "ok".into(),
                    ..Default::default()
                })
            }
        }

        let dir = tempdir().map_err(|e| e.to_string())?;
        let ws = dir.path().join("ws");
        std::fs::create_dir_all(&ws).map_err(|e| e.to_string())?;
        let paths = pinned_bench_paths(dir.path());
        let shared = open_shared_sqlite(paths.db_path()).map_err(|e| e.to_string())?;
        let agents = AgentStore::new(paths.clone());

        for i in 0..10 {
            agents
                .create(make_agent(
                    &format!("worker-{i}"),
                    &ws,
                    vec!["bench-distill".to_owned()],
                    false,
                ))
                .map_err(|e| e.to_string())?;
        }

        let llm = Arc::new(BenchDistillLlm {
            calls: AtomicUsize::new(0),
        });

        let build_rt = |client: Arc<BenchDistillLlm>| -> Result<Runtime, String> {
            let caps = CapabilityRegistry::new(dir.path().join("caps"));
            let a = AgentStore::new(paths.clone());
            let s = SessionStore::new(paths.clone());
            let ar = ArchiveStore::from_shared(shared.clone()).map_err(|e| e.to_string())?;
            let m = MemoryStore::from_shared(paths.clone(), shared.clone())
                .map_err(|e| e.to_string())?;
            let t = HubTaskStore::from_shared(paths.clone(), shared.clone())
                .map_err(|e| e.to_string())?;
            let rt = Runtime::with_custom_client(
                client,
                AcpRuntime::new(AcpCatalog::default()),
                "mock",
                a,
                s,
                ar,
                m,
                t,
                caps,
                CompactPolicy::default(),
                &ws,
            );
            let mut dcfg = MemoryDistillConfig::default();
            dcfg.idle_after_secs = 0;
            dcfg.cooldown_secs = 0;
            dcfg.max_ops_per_run = 8;
            rt.set_memory_distill_config(dcfg);
            Ok(rt)
        };

        let rt1 = build_rt(llm.clone())?;
        let mut total_added = 0usize;
        let mut total_rejected = 0usize;

        for i in 0..10 {
            let aid = format!("worker-{i}");
            rt1.sessions()
                .load_or_create_main(&aid)
                .await
                .map_err(|e| e.to_string())?;
            for turn in 0..2 {
                rt1.run_turn(
                    TurnRequest {
                        agent_id: aid.clone(),
                        session_id: MAIN_SESSION_ID.into(),
                        message: format!("turn {turn}: keep concise style and verify cargo build"),
                        images: vec![],
                        model_override: None,
                    },
                    None,
                )
                .await
                .map_err(|e| e.to_string())?;
            }
            let rep = rt1
                .distill_session_memory(&aid, MAIN_SESSION_ID, true)
                .await
                .map_err(|e| e.to_string())?;
            total_added += rep.added;
            total_rejected += rep.rejected_noise;
        }
        let calls_after_first = llm.calls.load(Ordering::SeqCst);

        // Construct brand-new Runtime over same SQLite DB (simulated daemon restart) & re-run all 10.
        let rt2 = build_rt(llm.clone())?;
        let mut restart_skipped = 0usize;
        for i in 0..10 {
            let aid = format!("worker-{i}");
            let rep = rt2
                .distill_session_memory(&aid, MAIN_SESSION_ID, true)
                .await
                .map_err(|e| e.to_string())?;
            if !rep.executed && rep.skip_reason == Some(DistillSkipReason::NoNewHistory) {
                restart_skipped += 1;
            }
        }
        let calls_after_restart = llm.calls.load(Ordering::SeqCst);
        let post_restart_calls = calls_after_restart.saturating_sub(calls_after_first);

        let all_distilled = rt2
            .memory()
            .recall(
                "distill_bench_valid_",
                Some(&["domain:bench-distill".to_owned()]),
                20,
            )
            .map_err(|e| e.to_string())?;
        let all_origins_distiller =
            all_distilled.len() == 10 && all_distilled.iter().all(|r| r.origin == "distiller");

        let passed = total_added == 10
            && total_rejected == 50
            && post_restart_calls == 0
            && restart_skipped == 10
            && all_origins_distiller;

        let metrics = json!({
            "sessions": 10,
            "valid_added": total_added,
            "noise_rejected": total_rejected,
            "noise_rejection_rate": (total_rejected as f64) / 50.0,
            "llm_calls_initial": calls_after_first,
            "post_restart_llm_calls": post_restart_calls,
            "restart_idempotent_skips": restart_skipped,
            "all_origins_distiller": all_origins_distiller,
        });
        let detail = format!(
            "10 sessions: added={total_added}/10, rejected_noise={total_rejected}/50, post_restart_llm_calls={post_restart_calls}"
        );
        Ok((passed, metrics, detail))
    }
    .await;

    match res {
        Ok((passed, metrics, detail)) => MemoryBenchScenarioOutcome {
            id: "distiller_precision_noise_gate_and_restart_idempotency".into(),
            name: "会话蒸馏噪声过滤与重启断点零重跑幂等".into(),
            passed,
            duration_ms: started.elapsed().as_millis() as u64,
            metrics,
            detail,
        },
        Err(err) => MemoryBenchScenarioOutcome {
            id: "distiller_precision_noise_gate_and_restart_idempotency".into(),
            name: "会话蒸馏噪声过滤与重启断点零重跑幂等".into(),
            passed: false,
            duration_ms: started.elapsed().as_millis() as u64,
            metrics: json!({}),
            detail: err,
        },
    }
}

/// Optional real-model bilingual cognitive evaluation comparing FTS5 vs live Dense Hybrid RRF
/// and real LLM session distillation when `ASTMORA_EMBED_*` / `ASTMORA_LLM_*` env vars are set.
pub async fn run_live_memory_cognitive_bench() -> Result<LiveMemoryBenchReport, DomainError> {
    let embedder = MemoryEmbedder::from_env();
    let api_llm = ApiLlmClient::from_env(None).ok();
    let llm_enabled = api_llm
        .as_ref()
        .is_some_and(|c| !c.default_model().trim().is_empty());

    if !embedder.is_enabled() && !llm_enabled {
        return Err(DomainError::InvalidInput(
            "live memory-bench requires ASTMORA_EMBED_ENDPOINT + ASTMORA_EMBED_MODEL and/or ASTMORA_LLM_ENDPOINT + ASTMORA_LLM_MODEL (+ ASTMORA_LLM_API_KEY)"
                .into(),
        ));
    }

    let dir = tempdir()?;
    let ws = dir.path().join("ws");
    std::fs::create_dir_all(&ws)?;
    let paths = pinned_bench_paths(dir.path());
    let shared = open_shared_sqlite(paths.db_path())?;
    let store = MemoryStore::from_shared(paths.clone(), shared.clone())?;
    let user_scope = MemoryScope::User;
    let domain_scope = MemoryScope::parse("domain:live-cognitive")?;
    let scopes = vec![user_scope.as_key(), domain_scope.as_key()];

    // 1. Seed 10 bilingual facts spanning paraphrase, preference retention, and technical facts.
    struct FactSeed<'a> {
        id_tag: &'a str,
        scope: &'a MemoryScope,
        kind: MemoryKind,
        content: &'a str,
    }
    let seeds = [
        FactSeed {
            id_tag: "pg",
            scope: &domain_scope,
            kind: MemoryKind::Fact,
            content: "pg_bouncer connection pool ceiling sits at forty connections per pod",
        },
        FactSeed {
            id_tag: "deploy",
            scope: &domain_scope,
            kind: MemoryKind::Rule,
            content: "payments 服务上线必须采用蓝绿发布方案，先通过健康检查再切换 Nginx 流量",
        },
        FactSeed {
            id_tag: "lang",
            scope: &user_scope,
            kind: MemoryKind::Rule,
            content: "用户偏好所有架构总结优先使用简洁中文并附关键文件路径",
        },
        FactSeed {
            id_tag: "redis",
            scope: &domain_scope,
            kind: MemoryKind::Fact,
            content: "session caching layer runs on Redis Sentinel port 26379",
        },
        FactSeed {
            id_tag: "tls",
            scope: &domain_scope,
            kind: MemoryKind::Rule,
            content: "edge reverse proxy terminates TLS 1.3 and forwards mTLS headers internally",
        },
        FactSeed {
            id_tag: "queue",
            scope: &domain_scope,
            kind: MemoryKind::Fact,
            content: "background billing retries use exponential backoff capped at 600 seconds",
        },
        FactSeed {
            id_tag: "k8s",
            scope: &domain_scope,
            kind: MemoryKind::Fact,
            content: "canary pods run readinessProbe on /healthz every 5 seconds",
        },
        FactSeed {
            id_tag: "audit",
            scope: &domain_scope,
            kind: MemoryKind::Rule,
            content: "all production credential rotations must emit immutable audit events",
        },
        FactSeed {
            id_tag: "vite",
            scope: &user_scope,
            kind: MemoryKind::Rule,
            content: "frontend workspace uses pnpm workspace filters rather than raw npm install",
        },
        FactSeed {
            id_tag: "sqlite",
            scope: &domain_scope,
            kind: MemoryKind::Fact,
            content: "embedded local state enables WAL journal_mode and synchronous NORMAL",
        },
    ];

    let mut id_by_tag: HashMap<&str, String> = HashMap::new();
    for s in &seeds {
        let rec = store.write_memory(s.scope, s.kind, s.content, MemoryTier::Archive)?;
        if embedder.is_enabled() {
            if let Some(vec) = embedder
                .embed_text_with_timeout(s.content, Duration::from_secs(5))
                .await
            {
                store.upsert_vector(&rec.id, embedder.model_key(), &vec)?;
            }
        }
        id_by_tag.insert(s.id_tag, rec.id);
    }

    // 2. Paraphrase & long-horizon retention queries (10 cases).
    let queries = [
        (
            "p1",
            "paraphrase_recall",
            "数据库单实例最大并发连接数上限是多少",
            "pg",
        ),
        (
            "p2",
            "paraphrase_recall",
            "灰度切流上线支付服务之前要做什么健康校验",
            "deploy",
        ),
        (
            "p3",
            "long_horizon_pref",
            "回答架构方案时的语言格式有什么偏好习惯",
            "lang",
        ),
        (
            "p4",
            "paraphrase_recall",
            "where is the distributed in-memory cache failover coordinated",
            "redis",
        ),
        (
            "p5",
            "paraphrase_recall",
            "how is encrypted transport handled at the edge ingress",
            "tls",
        ),
        (
            "p6",
            "paraphrase_recall",
            "账单异步失败任务重试等待的最大上限",
            "queue",
        ),
        (
            "p7",
            "paraphrase_recall",
            "容器探活接口路径和周期是什么",
            "k8s",
        ),
        (
            "p8",
            "long_horizon_pref",
            "rotating secrets compliance logging requirement",
            "audit",
        ),
        (
            "p9",
            "long_horizon_pref",
            "Node 前端项目安装依赖用什么包管理工具",
            "vite",
        ),
        (
            "p10",
            "paraphrase_recall",
            "local relational storage durability pragma settings",
            "sqlite",
        ),
    ];

    let mut fts_hits = 0usize;
    let mut hyb_hits = 0usize;
    let mut fts_rr = 0.0_f64;
    let mut hyb_rr = 0.0_f64;
    let mut fts_lat = Vec::new();
    let mut hyb_lat = Vec::new();
    let mut cases = Vec::new();

    for (cid, cat, q, tag) in queries {
        let target_id = &id_by_tag[tag];
        let t0 = Instant::now();
        let f_res = store.recall(q, Some(&scopes), 3)?;
        fts_lat.push(t0.elapsed().as_secs_f64() * 1000.0);
        if let Some(pos) = f_res.iter().position(|r| &r.id == target_id) {
            fts_hits += 1;
            fts_rr += 1.0 / ((pos + 1) as f64);
        }

        let t1 = Instant::now();
        let qvec = if embedder.is_enabled() {
            embedder
                .embed_query_with_timeout(q, Duration::from_secs(3))
                .await
        } else {
            None
        };
        let qvec_ref = qvec.as_deref().map(|v| (embedder.model_key(), v));
        let h_res = store.recall_hybrid(q, qvec_ref, Some(&scopes), false, 3)?;
        hyb_lat.push(t1.elapsed().as_secs_f64() * 1000.0);
        let h_pos = h_res.iter().position(|r| &r.id == target_id);
        if let Some(pos) = h_pos {
            hyb_hits += 1;
            hyb_rr += 1.0 / ((pos + 1) as f64);
        }

        cases.push(LiveCaseOutcome {
            id: cid.into(),
            category: cat.into(),
            passed: h_pos.is_some(),
            detail: format!(
                "target={tag}, fts5_hit={}, hybrid_rank={h_pos:?}",
                f_res.iter().any(|r| &r.id == target_id)
            ),
        });
    }

    // 3. Bi-temporal updates + Conflict hints (7 cases).
    let mut update_ok = 0usize;
    let mut conflict_ok = 0usize;
    let updates = [
        (
            "u1",
            "billing gRPC server binds 9090",
            "billing gRPC server migrated to 9443",
        ),
        (
            "u2",
            "analytics cron runs at 02:00 UTC",
            "analytics cron rescheduled to 04:30 UTC",
        ),
        (
            "u3",
            "checkout worker pool concurrency is 8",
            "checkout worker pool concurrency raised to 24",
        ),
        (
            "u4",
            "artifact bucket lives in us-east-1",
            "artifact bucket moved to ap-southeast-1",
        ),
    ];
    for (uid, old_c, new_c) in updates {
        let old_rec =
            store.write_memory(&domain_scope, MemoryKind::Fact, old_c, MemoryTier::Hot)?;
        if embedder.is_enabled() {
            if let Some(old_vec) = embedder
                .embed_text_with_timeout(old_c, Duration::from_secs(3))
                .await
            {
                store.upsert_vector(&old_rec.id, embedder.model_key(), &old_vec)?;
            }
        }
        let qvec = if embedder.is_enabled() {
            embedder
                .embed_text_with_timeout(new_c, Duration::from_secs(3))
                .await
        } else {
            None
        };
        let qvec_ref = qvec.as_deref().map(|v| (embedder.model_key(), v));
        let sim = store.find_similar_active(&domain_scope, new_c, qvec_ref, None, 3)?;
        let hint_hit = sim.iter().any(|h| h.id == old_rec.id);
        if hint_hit {
            conflict_ok += 1;
        }
        let (new_rec, _, _) = store.write_memory_with_options(
            &domain_scope,
            MemoryKind::Fact,
            new_c,
            MemoryTier::Hot,
            MemoryWriteOptions {
                supersede_id: Some(old_rec.id.clone()),
                ..Default::default()
            },
        )?;
        if let Some(new_vec) = qvec.as_deref() {
            store.upsert_vector(&new_rec.id, embedder.model_key(), new_vec)?;
        }
        let active = store.recall(new_c, Some(&scopes), 3)?;
        let ok = active.first().is_some_and(|r| r.id == new_rec.id)
            && !active.iter().any(|r| r.id == old_rec.id);
        if ok {
            update_ok += 1;
        }
        cases.push(LiveCaseOutcome {
            id: uid.into(),
            category: "bitemporal_and_conflict".into(),
            passed: ok && hint_hit,
            detail: format!("supersede_ok={ok}, conflict_hint={hint_hit}"),
        });
    }

    // 4. Abstention / false-positive guard (3 cases).
    let abstains = [
        ("a1", "CERN LHC superconducting magnet quench threshold"),
        ("a2", "火星探测器着陆降落伞开伞海拔是多少"),
        (
            "a3",
            "Sovereign quantum cryptography lattice modulus parameters",
        ),
    ];
    let mut fp_count = 0usize;
    for (aid, aq) in abstains {
        let qvec = if embedder.is_enabled() {
            embedder
                .embed_query_with_timeout(aq, Duration::from_secs(3))
                .await
        } else {
            None
        };
        let qvec_ref = qvec.as_deref().map(|v| (embedder.model_key(), v));
        let hits = store.recall_archived_hints_hybrid(aq, qvec_ref, Some(&scopes), 3)?;
        let clean = hits.is_empty();
        if !clean {
            fp_count += 1;
        }
        cases.push(LiveCaseOutcome {
            id: aid.into(),
            category: "abstention_guard".into(),
            passed: clean,
            detail: format!("false_positive_hits={}", hits.len()),
        });
    }

    // 5. Real LLM distillation precision & noise rejection (4 sessions when LLM is configured).
    let (distill_precision, distill_noise_rate) = if let Some(client) =
        api_llm.filter(|_| llm_enabled)
    {
        let agents = AgentStore::new(paths.clone());
        let mut agent_cfg = make_agent("live-eval-agent", &ws, vec![], false);
        agent_cfg.model = None;
        agents.create(agent_cfg)?;
        let sessions = SessionStore::new(paths.clone());
        let archive = ArchiveStore::from_shared(shared.clone())?;
        let tasks = HubTaskStore::from_shared(paths.clone(), shared.clone())?;
        let caps = CapabilityRegistry::new(dir.path().join("caps"));
        let model_id = client.default_model();
        let rt = Runtime::with_custom_client(
            Arc::new(client),
            AcpRuntime::new(AcpCatalog::default()),
            model_id,
            agents,
            sessions,
            archive.clone(),
            store.clone(),
            tasks,
            caps,
            CompactPolicy::default(),
            &ws,
        );
        let mut dcfg = MemoryDistillConfig::default();
        dcfg.idle_after_secs = 0;
        dcfg.cooldown_secs = 0;
        rt.set_memory_distill_config(dcfg);

        let sessions_data = [
            (
                "d1",
                "d1-pref",
                "请永久记住：所有 Rust 错误日志必须用 tracing::warn 输出结构化字段，不要用 eprintln。",
                "收到，后续 Rust 模块均改用 tracing::warn 链路日志。",
                true,
            ),
            (
                "d2",
                "d2-noise",
                "帮忙看一下刚刚的单测输出",
                "cargo test 输出显示 test result: ok. 142 passed; 0 failed; elapsed 1.2s。",
                false,
            ),
            (
                "d3",
                "d3-decision",
                "决定下来了：支付网关所有内部健康检查固定走 /internal/readyz，端口 8091。",
                "好的，已确认 /internal/readyz 与 8091 作为长期架构约定。",
                true,
            ),
            (
                "d4",
                "d4-chatter",
                "今天下午天气不错，先喝口水休息十分钟吧。",
                "好的，随时回来继续。",
                false,
            ),
        ];

        let mut total_emitted = 0usize;
        let mut noisy_or_wrong = 0usize;
        for (did, sid, umsg, amsg, expect_signal) in sessions_data {
            let mut hs = crate::domain::HotSession::new_main("live-eval-agent");
            hs.id = sid.to_owned();
            rt.sessions().create(&hs).await?;
            archive.append(&NewHistoryEntry {
                agent_id: "live-eval-agent",
                session_id: sid,
                session_kind: SessionKind::Main,
                role: MessageRole::User,
                content: umsg,
                thinking: None,
                tool_calls: &[],
                tool_call_id: None,
                tool_name: None,
                tool_path: None,
                created_at: Utc::now(),
            })?;
            archive.append(&NewHistoryEntry {
                agent_id: "live-eval-agent",
                session_id: sid,
                session_kind: SessionKind::Main,
                role: MessageRole::Assistant,
                content: amsg,
                thinking: None,
                tool_calls: &[],
                tool_call_id: None,
                tool_name: None,
                tool_path: None,
                created_at: Utc::now(),
            })?;
            let rep = rt
                .distill_session_memory("live-eval-agent", sid, true)
                .await?;
            let emitted = rep.added + rep.superseded;
            total_emitted += emitted;
            let case_ok = if expect_signal {
                emitted >= 1
            } else {
                noisy_or_wrong += emitted;
                emitted == 0
            };
            cases.push(LiveCaseOutcome {
                id: did.into(),
                category: "live_distillation".into(),
                passed: case_ok,
                detail: format!(
                    "expect_signal={expect_signal}, added={}, rejected_noise={}",
                    rep.added, rep.rejected_noise
                ),
            });
        }
        let prec = if total_emitted == 0 {
            0.0
        } else {
            round2(((total_emitted - noisy_or_wrong) as f64) / (total_emitted as f64))
        };
        let nrate = if total_emitted == 0 {
            0.0
        } else {
            round2((noisy_or_wrong as f64) / (total_emitted as f64))
        };
        (Some(prec), Some(nrate))
    } else {
        (None, None)
    };

    let all_passed = cases.iter().all(|c| c.passed);
    let total_cases = cases.len();

    Ok(LiveMemoryBenchReport {
        schema_version: 1,
        embedder_enabled: embedder.is_enabled(),
        embedder_model_key: embedder.model_key().to_owned(),
        llm_enabled,
        total_cases,
        all_passed,
        fts5_recall_at_3: round2((fts_hits as f64) / 10.0),
        hybrid_recall_at_3: round2((hyb_hits as f64) / 10.0),
        fts5_mrr: round2(fts_rr / 10.0),
        hybrid_mrr: round2(hyb_rr / 10.0),
        fts5_p50_ms: percentile_ms(&fts_lat, 0.50),
        hybrid_p50_ms: percentile_ms(&hyb_lat, 0.50),
        knowledge_update_accuracy: round2((update_ok as f64) / 4.0),
        abstention_false_positive_rate: round2((fp_count as f64) / 3.0),
        conflict_hint_accuracy: round2((conflict_ok as f64) / 4.0),
        distill_precision,
        distill_noise_rate,
        cases,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn memory_endurance_bench_fast_passes_all_7_scenarios() {
        let report = run_memory_endurance_bench(MemoryBenchConfig::fast())
            .await
            .expect("memory_bench should succeed");
        assert!(
            report.all_passed,
            "expected 7/7 scenarios to pass, got: {}",
            serde_json::to_string_pretty(&report).unwrap()
        );
        assert_eq!(report.passed_count, 7);
        assert_eq!(report.total_count, 7);
    }

    fn scan_dir_for_marker(dir: &std::path::Path, marker: &str, hits: &mut Vec<String>) {
        let Ok(rd) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in rd.flatten() {
            let path = entry.path();
            if path.is_dir() {
                scan_dir_for_marker(&path, marker, hits);
            } else if let Ok(bytes) = std::fs::read(&path) {
                if String::from_utf8_lossy(&bytes).contains(marker) {
                    hits.push(path.display().to_string());
                }
            }
        }
    }

    fn production_user_memory_path() -> Option<PathBuf> {
        let raw = std::env::var("ASTMORA_VAULT_DIR").ok()?;
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return None;
        }
        let candidate = PathBuf::from(trimmed)
            .join("_ai")
            .join("memory")
            .join("user.md");
        candidate.is_file().then_some(candidate)
    }

    fn file_sha256(path: &std::path::Path) -> String {
        let bytes = std::fs::read(path).unwrap_or_default();
        let mut hasher = Sha256::new();
        hasher.update(&bytes);
        format!("{:x}", hasher.finalize())
    }

    /// Inert unless spawned by `bench_7_ignores_astmora_vault_dir_sentinel`.
    #[test]
    fn bench_7_vault_env_sentinel_child() {
        if std::env::var("ASTMORA_BENCH_VAULT_CHILD").ok().as_deref() != Some("1") {
            return;
        }
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("build tokio runtime");
        let outcome = rt.block_on(super::bench_7_distiller_precision_and_restart_watermark());
        assert!(
            outcome.passed,
            "bench_7 must pass even when ASTMORA_VAULT_DIR points at a sentinel dir"
        );
    }

    /// Regression (fb_8e1d6f7fc07e / T-181): benchmark fixtures must never reach the production
    /// Vault even when the process env carries `ASTMORA_VAULT_DIR` (the ambient state that
    /// previously polluted production `_ai/memory/user.md` with 10 `distill_bench_*` entries).
    #[test]
    fn bench_7_ignores_astmora_vault_dir_sentinel() {
        let prod_user_md = production_user_memory_path();
        let before_hash = prod_user_md.as_ref().map(|p| (p.clone(), file_sha256(p)));

        let sentinel = tempdir().expect("sentinel tempdir");
        let sentinel_vault = sentinel.path().join("vault");
        std::fs::create_dir_all(&sentinel_vault).expect("sentinel vault dir");

        let exe = std::env::current_exe().expect("current test exe");
        let status = std::process::Command::new(&exe)
            .args([
                "--exact",
                "runtime::memory_bench::tests::bench_7_vault_env_sentinel_child",
                "--nocapture",
                "--test-threads=1",
            ])
            .env("ASTMORA_BENCH_VAULT_CHILD", "1")
            .env("ASTMORA_VAULT_DIR", &sentinel_vault)
            .status()
            .expect("spawn sentinel child");
        assert!(
            status.success(),
            "sentinel child process must exit 0, got {status:?}"
        );

        let mut hits = Vec::new();
        scan_dir_for_marker(sentinel.path(), "distill_bench_", &mut hits);
        assert!(
            hits.is_empty(),
            "bench fixtures leaked into the ASTMORA_VAULT_DIR sentinel: {hits:?}"
        );

        if let Some((path, expected)) = before_hash {
            let after = file_sha256(&path);
            assert_eq!(
                after,
                expected,
                "production user.md must stay byte-identical: {}",
                path.display()
            );
        }
    }
}
