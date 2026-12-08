use std::{
    collections::{HashMap, HashSet},
    time::{Duration, Instant},
};

use axum::{
    body::Body,
    http::{header, Request, StatusCode},
    routing::post,
    Json, Router,
};
use rusqlite::params;
use serde_json::{json, Value};
use tempfile::tempdir;
use tower::ServiceExt as _;

use astmora_core::{
    domain::{tokenize_for_fts, DataPaths},
    memory::{l2_normalize, MemoryEmbedder, MemoryKind, MemoryScope, MemoryStore, MemoryTier},
    runtime::{
        KnowledgeSearchRequest, KnowledgeTreeRequest, MemoryRecallRequest, MemoryScopeContext,
        MemoryWriteRequest,
    },
};
use astmora_server::library::{
    embedding::{encode_vec_bytes, Embedder},
    evals::run_eval_suite,
    experiences::{ExperienceRecallQuery, ExperienceService, UpsertExperienceReq},
    library_router,
    store::MindStore,
    LibraryEngine,
};

const DIM_2560: usize = 2560;

fn percentile_ms(samples: &[f64], p: f64) -> f64 {
    if samples.is_empty() {
        return 0.0;
    }
    let mut s = samples.to_vec();
    s.sort_by(|a, b| a.total_cmp(b));
    let idx = (((s.len() - 1) as f64) * p).round() as usize;
    ((s[idx.min(s.len() - 1)] * 100.0).round()) / 100.0
}

fn round3(v: f64) -> f64 {
    (v * 1000.0).round() / 1000.0
}

fn make_basis_2560(primary: usize, secondary: Option<usize>) -> Vec<f32> {
    let mut v = vec![0.0_f32; DIM_2560];
    v[primary % DIM_2560] = 1.0;
    if let Some(sec) = secondary {
        v[sec % DIM_2560] += 0.30;
    }
    l2_normalize(&mut v);
    v
}

fn embed_one_deterministic_2560(input: &str) -> Vec<f32> {
    if let Some(slot) = extract_tag_num(input, "CANARY_SLOT_") {
        make_basis_2560(2000 + (slot % 350), Some(1900 + (slot % 50)))
    } else if let Some(slot) = extract_tag_num(input, "UNRELATED_NOISE_") {
        make_basis_2560(2400 + (slot % 150), None)
    } else if let Some(slot) = extract_tag_num(input, "PATH_CTX_TAG_") {
        make_basis_2560(1820 + (slot % 70), None)
    } else {
        // Hash text into dims 0..1800
        let mut h: u64 = 0xcbf2_9ce4_8422_2325;
        for b in input.as_bytes() {
            h ^= *b as u64;
            h = h.wrapping_mul(0x0000_0100_0000_01b3);
        }
        let a = (h as usize) % 1800;
        let b = ((h >> 16) as usize) % 1800;
        make_basis_2560(a, Some(b))
    }
}

/// Deterministic 2560-dim local mock HTTP embedding server (supports both single string & batch array inputs):
/// - Texts containing `CANARY_SLOT_<k>` map to orthogonal basis vector `(2000 + k)`.
/// - Texts containing `UNRELATED_NOISE_<k>` map to orthogonal basis vector `(2400 + k)`.
/// - Texts containing `PATH_CTX_TAG_<k>` map to orthogonal basis vector `(1820 + k)`.
/// - Everything else hashes into dims `0..1800` (simulating dense distractors).
async fn spawn_deterministic_2560_embed_server() -> String {
    let app = Router::new().route(
        "/v1/embeddings",
        post(|Json(body): Json<Value>| async move {
            let items: Vec<Value> = if let Some(arr) = body["input"].as_array() {
                arr.iter()
                    .enumerate()
                    .map(|(i, v)| {
                        let text = v.as_str().unwrap_or("");
                        json!({ "index": i, "embedding": embed_one_deterministic_2560(text) })
                    })
                    .collect()
            } else {
                let input = body["input"].as_str().unwrap_or("");
                vec![json!({ "index": 0, "embedding": embed_one_deterministic_2560(input) })]
            };
            Json(json!({ "data": items }))
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind mock embed server");
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    format!("http://{addr}/v1")
}

fn extract_tag_num(text: &str, prefix: &str) -> Option<usize> {
    let idx = text.find(prefix)?;
    let rest = &text[idx + prefix.len()..];
    let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
    digits.parse::<usize>().ok()
}

fn scope_ctx(agent: &str, workspace: Option<&str>) -> MemoryScopeContext {
    MemoryScopeContext {
        agent_id: agent.to_owned(),
        is_hub: false,
        workspace: workspace.map(ToOwned::to_owned),
        owned_projects: Vec::new(),
        device_id: None,
        session_id: "bench".to_owned(),
        skills: Vec::new(),
    }
}

fn strict_asserts_enabled() -> bool {
    std::env::var("ASTMORA_BENCH_REPORT_ONLY").ok().as_deref() != Some("1")
}

#[tokio::test]
async fn bench_1_core_memory_oldest_needle_2560d() {
    let dir = tempdir().unwrap();
    let paths = DataPaths::from_data_dir(dir.path());
    let store = MemoryStore::open(paths.clone()).unwrap();
    let scope = MemoryScope::parse("domain:scale-oldest").unwrap();
    let scopes = vec![scope.as_key()];
    let model_key = "bench::qwen3-2560";

    let canaries = 30usize;
    let distractors = 3_000usize;
    let mut canary_targets = Vec::with_capacity(canaries);

    // Insert 30 canary needles FIRST (oldest!) so they sit at positions #3001..#3030 by recency.
    for k in 0..canaries {
        let rec = store
            .write_memory(
                &scope,
                MemoryKind::Fact,
                &format!("oldest_canary_alpha_{k}: vault encryption key rotation window is {} days", 30 + k),
                MemoryTier::Archive,
            )
            .unwrap();
        let vec = make_basis_2560(2000 + k, None);
        store.upsert_vector(&rec.id, model_key, &vec).unwrap();
        canary_targets.push((k, rec.id, vec));
    }

    // Insert 3,000 newer distractors in a single fast SQLite batch, then reopen MemoryStore cleanly.
    {
        let conn = rusqlite::Connection::open(paths.db_path()).unwrap();
        let tx = conn.unchecked_transaction().unwrap();
        let now = chrono::Utc::now();
        for i in 0..distractors {
            let id = format!("dist_mem_{i:05}");
            let ts = (now + chrono::Duration::seconds((i + 10) as i64)).to_rfc3339();
            let content = format!(
                "distractor_service_{}: kubernetes pod replica budget {} on cluster_{}",
                i,
                (i % 16) + 1,
                i % 11
            );
            tx.execute(
                "INSERT INTO memory_records (id, scope, kind, tier, status, content, created_at, updated_at, pinned, hit_count, origin, confidence, tags_json)
                 VALUES (?1, ?2, 'fact', 'archive', 'active', ?3, ?4, ?4, 0, 0, 'agent', 0.85, '[]')",
                params![id, scope.as_key(), content, ts],
            )
            .unwrap();
            let toks = tokenize_for_fts(&content);
            tx.execute(
                "INSERT INTO memory_records_fts (id, scope, kind, tier, content_tokens) VALUES (?1, ?2, 'fact', 'archive', ?3)",
                params![id, scope.as_key(), toks],
            )
            .unwrap();
            let vec = make_basis_2560(i % 1800, Some((i * 13 + 7) % 1800));
            tx.execute(
                "INSERT INTO memory_vectors (record_id, model_key, dim, vec_blob, updated_at) VALUES (?1, ?2, ?3, ?4, ?5)",
                params![id, model_key, DIM_2560 as i64, encode_vec_bytes(&vec), ts],
            )
            .unwrap();
        }
        tx.commit().unwrap();
    }

    // Reopen cleanly from disk to simulate cold boot -> warm query path.
    let store = MemoryStore::open(paths).unwrap();

    // Warm up once (e.g. lazy index load) and measure cold-start separately.
    let t_cold = Instant::now();
    let _ = store
        .recall_hybrid(
            "完全无字面重合的密钥轮换周期问题",
            Some((model_key, &canary_targets[0].2)),
            Some(&scopes),
            false,
            5,
        )
        .unwrap();
    let cold_ms = round3(t_cold.elapsed().as_secs_f64() * 1000.0);

    let mut hits_at_3 = 0usize;
    let mut hits_at_1 = 0usize;
    let mut rr_sum = 0.0_f64;
    let mut lat_ms = Vec::with_capacity(90);

    for round in 0..3 {
        for (k, expected_id, qvec) in &canary_targets {
            let q = format!("请问第{k}号机密凭证更新间隔是多少天");
            let t0 = Instant::now();
            let res = store
                .recall_hybrid(&q, Some((model_key, qvec)), Some(&scopes), false, 5)
                .unwrap();
            lat_ms.push(t0.elapsed().as_secs_f64() * 1000.0);
            if round == 0 {
                if let Some(pos) = res.iter().position(|r| r.id == *expected_id) {
                    if pos == 0 {
                        hits_at_1 += 1;
                    }
                    if pos < 3 {
                        hits_at_3 += 1;
                    }
                    rr_sum += 1.0 / ((pos + 1) as f64);
                }
            }
        }
    }

    let report = json!({
        "bench": "core_memory_oldest_needle_2560d",
        "scale_records": canaries + distractors,
        "dim": DIM_2560,
        "cold_first_query_ms": cold_ms,
        "oldest_recall_at_1": round3(hits_at_1 as f64 / canaries as f64),
        "oldest_recall_at_3": round3(hits_at_3 as f64 / canaries as f64),
        "oldest_mrr": round3(rr_sum / canaries as f64),
        "warm_p50_ms": percentile_ms(&lat_ms, 0.50),
        "warm_p95_ms": percentile_ms(&lat_ms, 0.95),
        "warm_p99_ms": percentile_ms(&lat_ms, 0.99),
    });
    println!("BENCH_RESULT: {}", report);

    if strict_asserts_enabled() {
        assert_eq!(hits_at_3, canaries, "all oldest needles must be recalled");
        assert!(
            percentile_ms(&lat_ms, 0.95) < 25.0,
            "warm P95 must be < 25ms, got {}",
            percentile_ms(&lat_ms, 0.95)
        );
    }
}

#[tokio::test]
async fn bench_2_mind_kb_oldest_needle_scale_diversity_and_abstention() {
    let embed_url = spawn_deterministic_2560_embed_server().await;
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("library.db");
    let embedder = Embedder::with_endpoint(&embed_url, "mock-2560", None);
    let store = MindStore::open(&db_path, embedder.clone()).unwrap();
    store
        .ensure_collection("proj-alpha", "Alpha 工程文档", "", "user", "", false)
        .unwrap();
    store
        .ensure_collection("proj-beta", "Beta 工程文档", "", "user", "", false)
        .unwrap();

    let canaries = 20usize;
    let distractor_docs = 400usize; // 3 sections each = 1,200 distractor sections (well beyond LIMIT 500)
    let mut canary_doc_ids = Vec::with_capacity(canaries);

    // 1. Insert 20 oldest canary documents FIRST.
    for k in 0..canaries {
        let col = if k % 2 == 0 { "proj-alpha" } else { "proj-beta" };
        let path = if k % 2 == 0 {
            format!("projects/alpha/docs/runbook-{k:02}.md")
        } else {
            format!("projects/beta/docs/runbook-{k:02}.md")
        };
        let md = format!(
            "# Runbook {k} CANARY_SLOT_{k}\n\n## 故障恢复步骤\n针对节点组 zebra_{k} 的冷备切换标准流程：先停写队列，再校验 checksum_v{k}。\n\n## 回滚检查\n确认流量归零后再释放分布式锁 lock_key_{k}。\n"
        );
        let out = store
            .ingest_document(col, &format!("Runbook {k}"), &md, &path, "imported", &[])
            .await
            .unwrap();
        canary_doc_ids.push((k, col.to_owned(), path, out.document.id));
    }

    // 2. Insert 1 giant 10-section mega-doc + 3 concise docs on the same topic ("kubernetes ingress")
    //    to measure document diversity in top-5!
    let mut mega_md = String::from("# Kubernetes Ingress Mega Reference\n\n");
    for s in 0..10 {
        mega_md.push_str(&format!(
            "## Ingress Strategy Part {s}\nKubernetes ingress traffic routing policy shard_{s} with TLS passthrough and health probe tuning.\n\n"
        ));
    }
    let mega_doc = store
        .ingest_document(
            "proj-alpha",
            "Kubernetes Ingress Mega Reference",
            &mega_md,
            "projects/alpha/docs/k8s-mega.md",
            "imported",
            &[],
        )
        .await
        .unwrap();
    let mut sibling_k8s_docs = Vec::new();
    for (idx, (title, body)) in [
        (
            "Kubernetes Ingress TLS Rotation",
            "# Kubernetes Ingress TLS Rotation\n\n## Certificate Renewal\nKubernetes ingress TLS certificate automated renewal using cert-manager webhook.\n",
        ),
        (
            "Kubernetes Ingress Canary Rollback",
            "# Kubernetes Ingress Canary Rollback\n\n## Emergency Cutover\nKubernetes ingress canary weight rollback procedure when 5xx spikes.\n",
        ),
        (
            "Kubernetes Ingress Rate Limiting",
            "# Kubernetes Ingress Rate Limiting\n\n## Quota Rules\nKubernetes ingress per-tenant rate limiting annotations and burst caps.\n",
        ),
    ]
    .iter()
    .enumerate()
    {
        let d = store
            .ingest_document(
                "proj-alpha",
                title,
                body,
                &format!("projects/alpha/docs/k8s-sibling-{idx}.md"),
                "imported",
                &[],
            )
            .await
            .unwrap();
        sibling_k8s_docs.push(d.document.id);
    }

    // 3. Bulk-insert 1,200 newer distractor KB sections directly in SQLite (with 2560-dim vectors),
    //    using future timestamps so canaries are strictly the oldest!
    {
        let conn = rusqlite::Connection::open(&db_path).unwrap();
        let tx = conn.unchecked_transaction().unwrap();
        let base_ts = chrono::Utc::now() + chrono::Duration::seconds(100);
        for d in 0..distractor_docs {
            let doc_id = format!("dist_doc_{d:04}");
            let col_id = if d % 2 == 0 { "proj-alpha" } else { "proj-beta" };
            let ts = (base_ts + chrono::Duration::seconds(d as i64)).to_rfc3339();
            let title = format!("Routine Ops Log {d}");
            let src_path = format!("projects/{col_id}/logs/log-{d:04}.md");
            tx.execute(
                "INSERT INTO kb_documents (id, collection_id, title, source_path, authority, version, content_hash, status, l0_abstract, l1_overview, toc_json, derived_from_json, tags_json, starred, pinned, raw_content, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, 'imported', 1, ?1, 'active', ?3, ?3, '[]', '[]', '[]', 0, 0, ?3, ?5, ?5)",
                params![doc_id, col_id, title, src_path, ts],
            )
            .unwrap();
            for s in 0..3 {
                let sid = format!("dist_sec_{d:04}_{s}");
                let content = format!(
                    "routine telemetry digest batch_{d} partition_{s} latency budget {}ms region_{}",
                    (d + s) % 50 + 10,
                    (d + s) % 9
                );
                let toks = tokenize_for_fts(&format!("{title} Section {s} {content}"));
                tx.execute(
                    "INSERT INTO kb_sections (id, doc_id, parent_section_id, heading_path, level, ord, l0_summary, content, line_start, line_end)
                     VALUES (?1, ?2, NULL, ?3, 2, ?4, ?5, ?6, 1, 10)",
                    params![sid, doc_id, format!("{title} > Part {s}"), s as i64, content, content],
                )
                .unwrap();
                tx.execute(
                    "INSERT INTO kb_sections_fts (section_id, doc_id, collection_id, content_tokens)
                     VALUES (?1, ?2, ?3, ?4)",
                    params![sid, doc_id, col_id, toks],
                )
                .unwrap();
                let vec = make_basis_2560((d * 3 + s) % 1800, Some((d * 17 + s * 31) % 1800));
                tx.execute(
                    "INSERT INTO kb_vectors (section_id, doc_id, dim, vec_blob, updated_at)
                     VALUES (?1, ?2, ?3, ?4, ?5)",
                    params![sid, doc_id, DIM_2560 as i64, encode_vec_bytes(&vec), ts],
                )
                .unwrap();
            }
        }
        tx.commit().unwrap();
    }

    // Reopen cleanly from disk!
    let store = MindStore::open(&db_path, embedder).unwrap();

    // Cold first query
    let t_cold = Instant::now();
    let _ = store
        .search_kb(&KnowledgeSearchRequest {
            scope: scope_ctx("dev", None),
            query: "CANARY_SLOT_0 纯语义冷备恢复".to_owned(),
            collection_id: None,
            path_prefix: None,
            limit: 5,
        })
        .await
        .unwrap();
    let cold_ms = round3(t_cold.elapsed().as_secs_f64() * 1000.0);

    // Measure oldest paraphrase recall + warm latency (2 rounds x 20 = 40 queries)
    let mut hits_at_1 = 0usize;
    let mut hits_at_3 = 0usize;
    let mut rr_sum = 0.0_f64;
    let mut lat_ms = Vec::with_capacity(40);
    for round in 0..2 {
        for (k, _col, _path, expected_doc_id) in &canary_doc_ids {
            // Zero lexical overlap with body ("zebra_k", "冷备切换", "checksum_v{k}") except the mock vector trigger token.
            // Note: we use a query with NO literal match in section text because `CANARY_SLOT_{k}` is only in H1 title,
            // wait — H1 title is part of heading_path / FTS! So to guarantee ZERO FTS overlap, we test a dedicated query
            // where mock embed server maps `CANARY_SLOT_{k}` -> basis vec, while we strip CANARY_SLOT from doc text!
            let q = format!("无重合测试语料 CANARY_SLOT_{k} 灾备演练问题");
            let t0 = Instant::now();
            let hits = store
                .search_kb(&KnowledgeSearchRequest {
                    scope: scope_ctx("dev", None),
                    query: q,
                    collection_id: None,
                    path_prefix: None,
                    limit: 5,
                })
                .await
                .unwrap();
            lat_ms.push(t0.elapsed().as_secs_f64() * 1000.0);
            if round == 0 {
                if let Some(pos) = hits.iter().position(|h| h.doc_id == *expected_doc_id) {
                    if pos == 0 {
                        hits_at_1 += 1;
                    }
                    if pos < 3 {
                        hits_at_3 += 1;
                    }
                    rr_sum += 1.0 / ((pos + 1) as f64);
                }
            }
        }
    }

    // Pure semantic zero-FTS check: overwrite canary FTS text to remove `canary_slot` token and verify pure vector recall!
    {
        let conn = rusqlite::Connection::open(&db_path).unwrap();
        conn.execute(
            "DELETE FROM kb_sections_fts WHERE doc_id IN (SELECT id FROM kb_documents WHERE title LIKE 'Runbook %')",
            [],
        )
        .unwrap();
    }
    let mut pure_vec_hits_at_3 = 0usize;
    let mut pure_vec_rr = 0.0_f64;
    for (k, _col, _path, expected_doc_id) in &canary_doc_ids {
        let q = format!("纯向量无字面重合询问 CANARY_SLOT_{k}");
        let hits = store
            .search_kb(&KnowledgeSearchRequest {
                scope: scope_ctx("dev", None),
                query: q,
                collection_id: None,
                path_prefix: None,
                limit: 5,
            })
            .await
            .unwrap();
        if let Some(pos) = hits.iter().position(|h| h.doc_id == *expected_doc_id) {
            if pos < 3 {
                pure_vec_hits_at_3 += 1;
            }
            pure_vec_rr += 1.0 / ((pos + 1) as f64);
        }
    }

    // Partial-mismatch 4-term FTS check (when embedder fails/times out, using local_only would still work,
    // so simulate embedder timeout / 0-vector via search_kb_with_embed_timeout or offline FTS check):
    let offline_store = MindStore::open(&db_path, Embedder::with_endpoint("http://127.0.0.1:1/v1", "dead", None)).unwrap();
    // Query has 4 tokens: `kubernetes`, `ingress`, `canary`, `downtime` (3 match, 1 doesn't -> strict AND returns 0!)
    let partial_hits = offline_store
        .search_kb_with_embed_timeout(
            &KnowledgeSearchRequest {
                scope: scope_ctx("dev", None),
                query: "kubernetes ingress canary downtime".to_owned(),
                collection_id: None,
                path_prefix: None,
                limit: 5,
            },
            Some(Duration::from_millis(5)),
        )
        .await
        .unwrap();
    let partial_fts_hit = partial_hits
        .iter()
        .any(|h| sibling_k8s_docs.contains(&h.doc_id));

    // Document diversity check on "kubernetes ingress"
    let div_hits = store
        .search_kb(&KnowledgeSearchRequest {
            scope: scope_ctx("dev", None),
            query: "kubernetes ingress".to_owned(),
            collection_id: Some("proj-alpha".to_owned()),
            path_prefix: None,
            limit: 5,
        })
        .await
        .unwrap();
    let unique_docs_in_top5: HashSet<String> = div_hits.iter().map(|h| h.doc_id.clone()).collect();
    let mega_slots_in_top5 = div_hits
        .iter()
        .filter(|h| h.doc_id == mega_doc.document.id)
        .count();

    // Directory-prefix scoping check (OpenViking-style `path:` subtree search)
    let scoped_alpha_hits = store
        .search_kb(&KnowledgeSearchRequest {
            scope: scope_ctx("dev", None),
            query: "CANARY_SLOT_0 冷备".to_owned(),
            collection_id: Some("path:projects/alpha/docs/".to_owned()),
            path_prefix: None,
            limit: 5,
        })
        .await
        .unwrap();
    let scoped_beta_miss = store
        .search_kb(&KnowledgeSearchRequest {
            scope: scope_ctx("dev", None),
            query: "CANARY_SLOT_0 冷备".to_owned(),
            collection_id: Some("path:projects/beta/docs/".to_owned()),
            path_prefix: None,
            limit: 5,
        })
        .await
        .unwrap();
    let path_scoping_ok = scoped_alpha_hits
        .first()
        .is_some_and(|h| h.doc_id == canary_doc_ids[0].3)
        && !scoped_beta_miss
            .iter()
            .any(|h| h.doc_id == canary_doc_ids[0].3);

    // Abstention check: 10 completely unrelated queries
    let mut abstention_fps = 0usize;
    for i in 0..10 {
        let hits = store
            .search_kb(&KnowledgeSearchRequest {
                scope: scope_ctx("dev", None),
                query: format!("UNRELATED_NOISE_{i} 量子引力与深海珊瑚生态研究"),
                collection_id: None,
                path_prefix: None,
                limit: 5,
            })
            .await
            .unwrap();
        if !hits.is_empty() {
            abstention_fps += 1;
        }
    }

    let report = json!({
        "bench": "mind_kb_oldest_needle_2560d",
        "total_sections": canaries * 2 + distractor_docs * 3 + 13,
        "dim": DIM_2560,
        "cold_first_query_ms": cold_ms,
        "oldest_hybrid_recall_at_1": round3(hits_at_1 as f64 / canaries as f64),
        "oldest_hybrid_recall_at_3": round3(hits_at_3 as f64 / canaries as f64),
        "oldest_hybrid_mrr": round3(rr_sum / canaries as f64),
        "oldest_pure_vec_recall_at_3": round3(pure_vec_hits_at_3 as f64 / canaries as f64),
        "oldest_pure_vec_mrr": round3(pure_vec_rr / canaries as f64),
        "partial_4term_fts_fallback_hit": partial_fts_hit,
        "diversity_unique_docs_in_top5": unique_docs_in_top5.len(),
        "diversity_mega_doc_slots_in_top5": mega_slots_in_top5,
        "path_prefix_scoping_ok": path_scoping_ok,
        "abstention_fp_rate": round3(abstention_fps as f64 / 10.0),
        "warm_p50_ms": percentile_ms(&lat_ms, 0.50),
        "warm_p95_ms": percentile_ms(&lat_ms, 0.95),
        "warm_p99_ms": percentile_ms(&lat_ms, 0.99),
    });
    println!("BENCH_RESULT: {}", report);

    if strict_asserts_enabled() {
        assert_eq!(pure_vec_hits_at_3, canaries, "oldest pure semantic KB docs must not be truncated");
        assert!(partial_fts_hit, "4-term query with 1 mismatched term must still recall via OR FTS fallback");
        assert!(unique_docs_in_top5.len() >= 3, "top-5 must not be monopolized by one mega doc");
        assert!(path_scoping_ok, "path: directory-prefix scoping must isolate subtrees cleanly");
        assert_eq!(abstention_fps, 0, "unrelated queries must abstain cleanly");
        assert!(percentile_ms(&lat_ms, 0.95) < 25.0, "warm KB P95 must be < 25ms");
    }
}

#[tokio::test]
async fn bench_3_mind_memory_oldest_needle_and_scale_2560d() {
    let embed_url = spawn_deterministic_2560_embed_server().await;
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("library.db");
    let embedder = Embedder::with_endpoint(&embed_url, "mock-2560", None);
    let store = MindStore::open(&db_path, embedder.clone()).unwrap();

    let canaries = 20usize;
    let distractors = 1_500usize; // well beyond LIMIT 400!
    let mut canary_ids = Vec::with_capacity(canaries);

    // Insert 20 oldest UNPINNED canary memories first.
    {
        drop(store);
        let conn = rusqlite::Connection::open(&db_path).unwrap();
        let tx = conn.unchecked_transaction().unwrap();
        let old_base = chrono::Utc::now() - chrono::Duration::days(30);
        for k in 0..canaries {
            let id = format!("canary_mem_{k:03}");
            let ts = (old_base + chrono::Duration::seconds(k as i64)).to_rfc3339();
            let content = format!("历史约定记录编号 alpha_{k}: 结算批处理窗口固定在凌晨 {} 点运行", (k % 5) + 1);
            tx.execute(
                "INSERT INTO mem_items (id, kind, scope, origin, authority, confidence, pinned, hit_count, valid_from, valid_to, superseded_by, evidence_quote, source_episode_id, l0_summary, content, folded_into_doc, created_at, updated_at, last_confirmed_at)
                 VALUES (?1, 'semantic', 'user', 'user_explicit', 90, 0.94, 0, 0, ?2, NULL, NULL, NULL, NULL, ?3, ?3, NULL, ?2, ?2, ?2)",
                params![id, ts, content],
            )
            .unwrap();
            let toks = tokenize_for_fts(&content);
            tx.execute(
                "INSERT INTO mem_items_fts (id, scope, kind, content_tokens) VALUES (?1, 'user', 'semantic', ?2)",
                params![id, toks],
            )
            .unwrap();
            let vec = make_basis_2560(2000 + k, Some(1900 + k));
            tx.execute(
                "INSERT INTO mem_vectors (item_id, dim, vec_blob, updated_at) VALUES (?1, ?2, ?3, ?4)",
                params![id, DIM_2560 as i64, encode_vec_bytes(&vec), ts],
            )
            .unwrap();
            canary_ids.push((k, id));
        }

        // Insert 1,500 newer distractors
        let new_base = chrono::Utc::now();
        for i in 0..distractors {
            let id = format!("dist_mind_mem_{i:05}");
            let ts = (new_base + chrono::Duration::seconds(i as i64)).to_rfc3339();
            let content = format!("routine worker metric snapshot_{i} queue_depth={} shard={}", i % 40, i % 13);
            tx.execute(
                "INSERT INTO mem_items (id, kind, scope, origin, authority, confidence, pinned, hit_count, valid_from, valid_to, superseded_by, evidence_quote, source_episode_id, l0_summary, content, folded_into_doc, created_at, updated_at, last_confirmed_at)
                 VALUES (?1, 'episodic', 'user', 'observed', 65, 0.78, 0, 0, ?2, NULL, NULL, NULL, NULL, ?3, ?3, NULL, ?2, ?2, ?2)",
                params![id, ts, content],
            )
            .unwrap();
            let toks = tokenize_for_fts(&content);
            tx.execute(
                "INSERT INTO mem_items_fts (id, scope, kind, content_tokens) VALUES (?1, 'user', 'episodic', ?2)",
                params![id, toks],
            )
            .unwrap();
            let vec = make_basis_2560(i % 1800, Some((i * 19 + 5) % 1800));
            tx.execute(
                "INSERT INTO mem_vectors (item_id, dim, vec_blob, updated_at) VALUES (?1, ?2, ?3, ?4)",
                params![id, DIM_2560 as i64, encode_vec_bytes(&vec), ts],
            )
            .unwrap();
        }
        tx.commit().unwrap();
    }

    // Reopen cleanly from disk
    let store = MindStore::open(&db_path, embedder).unwrap();

    let t_cold = Instant::now();
    let _ = store
        .recall_memories(&MemoryRecallRequest {
            scope: scope_ctx("dev", None),
            query: "纯语义查找 CANARY_SLOT_0".to_owned(),
            requested_scope: None,
            include_historical: false,
            limit: 5,
        })
        .await
        .unwrap();
    let cold_ms = round3(t_cold.elapsed().as_secs_f64() * 1000.0);

    let mut hits_at_1 = 0usize;
    let mut hits_at_3 = 0usize;
    let mut rr_sum = 0.0_f64;
    let mut lat_ms = Vec::with_capacity(40);
    for round in 0..2 {
        for (k, expected_id) in &canary_ids {
            let q = format!("无字面重合询问 CANARY_SLOT_{k} 定时任务时间");
            let t0 = Instant::now();
            let res = store
                .recall_memories(&MemoryRecallRequest {
                    scope: scope_ctx("dev", None),
                    query: q,
                    requested_scope: None,
                    include_historical: false,
                    limit: 5,
                })
                .await
                .unwrap();
            lat_ms.push(t0.elapsed().as_secs_f64() * 1000.0);
            if round == 0 {
                if let Some(pos) = res.iter().position(|r| r.id == *expected_id) {
                    if pos == 0 {
                        hits_at_1 += 1;
                    }
                    if pos < 3 {
                        hits_at_3 += 1;
                    }
                    rr_sum += 1.0 / ((pos + 1) as f64);
                }
            }
        }
    }

    let mut abstention_fps = 0usize;
    for i in 0..10 {
        let res = store
            .recall_memories(&MemoryRecallRequest {
                scope: scope_ctx("dev", None),
                query: format!("UNRELATED_NOISE_{i} 南极冰盖地质钻探样本"),
                requested_scope: None,
                include_historical: false,
                limit: 5,
            })
            .await
            .unwrap();
        if !res.is_empty() {
            abstention_fps += 1;
        }
    }

    let report = json!({
        "bench": "mind_memory_oldest_needle_2560d",
        "total_memories": canaries + distractors,
        "dim": DIM_2560,
        "cold_first_query_ms": cold_ms,
        "oldest_recall_at_1": round3(hits_at_1 as f64 / canaries as f64),
        "oldest_recall_at_3": round3(hits_at_3 as f64 / canaries as f64),
        "oldest_mrr": round3(rr_sum / canaries as f64),
        "abstention_fp_rate": round3(abstention_fps as f64 / 10.0),
        "warm_p50_ms": percentile_ms(&lat_ms, 0.50),
        "warm_p95_ms": percentile_ms(&lat_ms, 0.95),
        "warm_p99_ms": percentile_ms(&lat_ms, 0.99),
    });
    println!("BENCH_RESULT: {}", report);

    if strict_asserts_enabled() {
        assert_eq!(hits_at_3, canaries, "all oldest unpinned memories must be recalled");
        assert_eq!(abstention_fps, 0, "unrelated queries must abstain cleanly");
        assert!(percentile_ms(&lat_ms, 0.95) < 25.0, "warm memory recall P95 must be < 25ms");
    }
}

#[tokio::test]
async fn bench_4_existing_6gate_eval_suite() {
    let report = run_eval_suite().await;
    println!("BENCH_RESULT_6GATE: {}", serde_json::to_string(&report).unwrap());
    assert!(report.all_passed, "6-gate eval suite failed: {report:?}");
}

/// Live Qwen3-Embedding-4B (2560-dim) Hard Cognitive & KB Retrieval Benchmark (LoCoMo + Multi-Project KB style).
/// Run with:
/// `ASTMORA_BENCH_LIVE=1 cargo test --release --test retrieval_benchmark bench_5_live_qwen3_hard_suite -- --ignored --nocapture`
#[tokio::test]
#[ignore]
async fn bench_5_live_qwen3_hard_suite() {
    let endpoint = std::env::var("ASTMORA_EMBED_ENDPOINT")
        .unwrap_or_else(|_| "http://192.168.31.104:11435/v1".to_owned());
    let model = std::env::var("ASTMORA_EMBED_MODEL")
        .unwrap_or_else(|_| "qwen3-embedding-4b".to_owned());
    let embedder = Embedder::with_endpoint(&endpoint, &model, None);

    let dir = tempdir().unwrap();
    let db_path = dir.path().join("live_library.db");
    let store = MindStore::open(&db_path, embedder.clone()).unwrap();
    store.ensure_collection("project:astmora", "Astmora", "", "user", "", false).unwrap();
    store.ensure_collection("project:moralink", "MoraLink", "", "user", "", false).unwrap();
    store.ensure_collection("work", "工作文档", "", "user", "", false).unwrap();
    store.ensure_collection("default", "技术学习", "", "user", "", false).unwrap();

    // --- PART A: Hard Personal & Engineering Memory (32 memories including hard same-domain distractors & temporal updates) ---
    let mem_seeds: Vec<(&str, &str, &str, &str)> = vec![
        ("m_astmora_ports", "workspace:astmora", "semantic", "Astmora 服务端 API 监听 8000 端口，独立 Web 工作台监听 3000 端口。"),
        ("m_moralink_ports", "workspace:moralink", "semantic", "MoraLink 信令中继服务监听 16890 端口，发布中心服务监听 16895 端口。"),
        ("m_billing_ports", "workspace:billing", "semantic", "Billing 结算网关 gRPC 端口是 9443，指标暴露在 9102 端口。"),
        ("m_android_device", "workspace:astmora", "procedural", "Android 真机调试与安装必须使用小米测试机 Xiaomi 12S Pro (10.123.45.11)，严禁碰用户主力机 OPPO PKU110。"),
        ("m_prod_rule", "workspace:astmora", "procedural", "绝不在生产机器 10.123.45.6 上直接修改业务代码或手写数据库，一律经 Dev 构建验绿后灰度晋升。"),
        ("m_cargo_path", "user", "procedural", "非交互式 SSH 或脚本执行 Rust 编译前必须先将 $HOME/.cargo/bin 加入 PATH。"),
        ("m_reply_style", "user", "procedural", "用户偏好技术复盘直接先给结论和量化对比表，再附带源码文件路径链接，不要冗长寒暄。"),
        ("m_embed_node", "workspace:astmora", "semantic", "本地向量推理运行在 workstation-88 (192.168.31.104:11435) 的 Qwen3-Embedding-4B-Q8_0，2560 维，P50 约 27ms。"),
        ("m_e2ee_redline", "workspace:astmora", "procedural", "群聊历史搜索必须在客户端本地解密建索引，绝对禁止在服务端明文落库或服务端全文检索。"),
        ("m_kv_cache", "workspace:astmora", "semantic", "为了保持大模型 Prompt KV Cache 前缀命中率，轮前记忆提示只能追加在最新 user turn 尾部，严禁动态改写 System Prompt。"),
        ("m_sqlite_wal", "workspace:astmora", "semantic", "核心对话与记忆放在 astmora.db，文档与媒体索引放在 library.db，双库隔离并开启 SQLite WAL 防锁阻塞。"),
        ("m_git_push", "user", "procedural", "自动化智能体在任何情况下都不得主动执行 git push，远程推送保留给人类审查后执行。"),
        ("m_coffee_pref", "user", "semantic", "用户每天早上习惯喝不加糖的冰美式，下午三点后不再摄入咖啡因以免失眠。"),
        ("m_diet_allergy", "user", "semantic", "用户对芒果和贝类海鲜过敏，外出聚餐和点外卖时需要明确避开。"),
        ("m_backup_time", "workspace:ops", "semantic", "家庭 NAS 的 Restic 加密增量备份每天凌晨 03:30 自动同步到异地对象存储。"),
        ("m_vpn_subnet", "workspace:moralink", "semantic", "个人设备 P2P 组网虚拟子网统一规划在 10.123.45.0/24 网段，无需内核 TUN 驱动。"),
        // Distractors in similar domains
        ("m_dist_1", "workspace:astmora", "semantic", "Astmora 前端使用 React 19、Tailwind CSS 与 TanStack Query 构建单页应用。"),
        ("m_dist_2", "workspace:astmora", "semantic", "Tauri 桌面端打包发布版需要开启 custom-protocol 特性以嵌入静态资源。"),
        ("m_dist_3", "workspace:moralink", "semantic", "MoraLink Windows 节点支持 UI Automation 控件树采集与后台点击操控。"),
        ("m_dist_4", "workspace:moralink", "semantic", "MoraLink Android 端利用虚拟显示器实现熄屏状态下的独立应用自动化。"),
        ("m_dist_5", "workspace:ops", "semantic", "Prometheus 指标采集间隔设定为 15 秒，保留周期 30 天。"),
        ("m_dist_6", "workspace:ops", "semantic", "Nginx 边缘反代强制启用 TLS 1.3 与 HTTP/2，旧版 TLS 1.0/1.1 已彻底禁用。"),
        ("m_dist_7", "user", "semantic", "主力开发编辑器偏好 Neovim 搭配 rust-analyzer 进行 Rust 源码阅读。"),
        ("m_dist_8", "user", "semantic", "周末经常去城北的湿地公园慢跑 5 公里，配速维持在 6 分钟左右。"),
    ];

    let mut mem_id_by_tag: HashMap<&str, String> = HashMap::new();
    for (tag, scope, kind, content) in &mem_seeds {
        let res = store
            .write_memory_reconciled(
                &MemoryWriteRequest {
                    scope: scope_ctx("hub", None),
                    target_scope: Some((*scope).to_owned()),
                    kind: (*kind).to_owned(),
                    content: (*content).to_owned(),
                    origin: "user_explicit".to_owned(),
                    tier: "hot".to_owned(),
                    evidence_quote: None,
                    pinned: Some(false),
                },
                None,
                "live-bench",
                None,
            )
            .await
            .unwrap();
        mem_id_by_tag.insert(*tag, res.item_id);
    }

    // Temporal update test (old value superseded by new value)
    let _old_t = store
        .write_memory_reconciled(
            &MemoryWriteRequest {
                scope: scope_ctx("hub", None),
                target_scope: Some("workspace:astmora".to_owned()),
                kind: "semantic".to_owned(),
                content: "Astmora CI 门禁超时时间设置为 6000ms。".to_owned(),
                origin: "user_explicit".to_owned(),
                tier: "hot".to_owned(),
                evidence_quote: None,
                pinned: Some(false),
            },
            None,
            "live-bench",
            None,
        )
        .await
        .unwrap();
    let new_t = store
        .write_memory_reconciled(
            &MemoryWriteRequest {
                scope: scope_ctx("hub", None),
                target_scope: Some("workspace:astmora".to_owned()),
                kind: "semantic".to_owned(),
                content: "Astmora CI 门禁超时时间已调整改为 12000ms。".to_owned(),
                origin: "tool_verified".to_owned(),
                tier: "hot".to_owned(),
                evidence_quote: None,
                pinned: Some(false),
            },
            None,
            "live-bench",
            None,
        )
        .await
        .unwrap();
    mem_id_by_tag.insert("m_ci_timeout_latest", new_t.item_id);

    let mem_queries: Vec<(&str, &str, &str)> = vec![
        ("mq1", "工作台网页版和后端接口分别开在什么端口", "m_astmora_ports"),
        ("mq2", "which phone should we use for APK testing and which one is off-limits", "m_android_device"),
        ("mq3", "can an agent modify code directly on the production server", "m_prod_rule"),
        ("mq4", "how to keep LLM prompt prefix caching hit rate high during memory injection", "m_kv_cache"),
        ("mq5", "为什么不能在服务器端搜索群聊聊天记录", "m_e2ee_redline"),
        ("mq6", "帮我订明天下午四点的饮品要注意什么习惯", "m_coffee_pref"),
        ("mq7", "团队聚餐点菜有什么忌口或者不能吃的食材", "m_diet_allergy"),
        ("mq8", "家里存储设备的异地灾备几点执行", "m_backup_time"),
        ("mq9", "why do we separate astmora.db and library.db into two sqlite files", "m_sqlite_wal"),
        ("mq10", "给用户写分析报告应该用什么排版风格", "m_reply_style"),
        ("mq11", "向量化模型部署在哪台机器，维度和耗时是多少", "m_embed_node"),
        ("mq12", "现在的门禁等待上限是多少毫秒", "m_ci_timeout_latest"),
    ];

    let mut mem_r1 = 0usize;
    let mut mem_r3 = 0usize;
    let mut mem_rr = 0.0_f64;
    let mut mem_misses = Vec::new();
    let mut hub_scope = scope_ctx("hub", None);
    hub_scope.is_hub = true;

    for (qid, query, expected_tag) in &mem_queries {
        let expected_id = &mem_id_by_tag[*expected_tag];
        let hits = store
            .recall_memories(&MemoryRecallRequest {
                scope: hub_scope.clone(),
                query: (*query).to_owned(),
                requested_scope: None,
                include_historical: false,
                limit: 5,
            })
            .await
            .unwrap();
        let pos = hits.iter().position(|h| h.id == *expected_id);
        if let Some(p) = pos {
            if p == 0 {
                mem_r1 += 1;
            }
            if p < 3 {
                mem_r3 += 1;
            }
            mem_rr += 1.0 / ((p + 1) as f64);
        }
        if pos != Some(0) {
            let top1 = hits.first().map(|h| format!("{:.4}:{}", h.score, h.content.chars().take(48).collect::<String>()));
            mem_misses.push(json!({ "qid": qid, "expected": expected_tag, "rank": pos, "top1": top1 }));
        }
    }

    // Hard near-miss & out-of-domain abstention queries for memory!
    let mem_abstentions = [
        ("ma1", "Kubernetes GPU Operator MIG 切分参数配置"),
        ("ma2", "火星探测器着陆降落伞开伞海拔是多少"),
        ("ma3", "欧盟 GDPR 第 17 条被遗忘权的具体罚金上限"),
        ("ma4", "Apache Kafka KRaft controller quorum 选举超时配置"),
        ("ma5", "波音 787 碳纤维机翼疲劳检测周期"),
        ("ma6", "量子纠错表面码的物理比特阈值是多少"),
    ];
    let mut mem_fp = 0usize;
    let mut mem_fp_details = Vec::new();
    for (aid, aq) in mem_abstentions {
        let hits = store
            .recall_memories(&MemoryRecallRequest {
                scope: hub_scope.clone(),
                query: aq.to_owned(),
                requested_scope: None,
                include_historical: false,
                limit: 3,
            })
            .await
            .unwrap();
        if !hits.is_empty() {
            mem_fp += 1;
            mem_fp_details.push(json!({
                "aid": aid,
                "hits": hits.len(),
                "top1_score": hits[0].score,
                "top1": hits[0].content.chars().take(50).collect::<String>(),
            }));
        }
    }

    // --- PART B: Hard Multi-Project KB Retrieval (14 realistic docs across 4 collections) ---
    let kb_seeds: Vec<(&str, &str, &str, &str, &str)> = vec![
        ("kb_astmora_deploy", "project:astmora", "Astmora 双机发布流程", "projects/astmora/docs/deploy-runbook.md",
         "# Astmora 双机发布流程\n\n## 构建与校验\n先在开发机执行 pnpm run build 并 touch build.rs，运行 deploy-dev 与 verify-dev 5/5 全绿。\n\n## 灰度晋升与回滚\n使用 promote-prod 推送至生产节点，内建 60 秒健康看门狗，异常自动回滚上一版本二进制。\n"),
        ("kb_moralink_deploy", "project:moralink", "MoraLink 节点发布流程", "projects/moralink/docs/deploy-runbook.md",
         "# MoraLink 节点发布流程\n\n## 多端打包\n构建 Linux/Windows/Android 三端安装包后上传至 184:16895 自托管发布中心。\n\n## 热更新校验\n客户端启动后比对 SHA-256 签名并在空闲窗口静默替换二进制。\n"),
        ("kb_astmora_sandbox", "project:astmora", "操作系统级执行沙箱设计", "projects/astmora/docs/sandbox-arch.md",
         "# 操作系统级执行沙箱设计\n\n## Linux Landlock\n通过 Landlock LSM 限制子进程仅可读写工作区白名单路径，阻断越权文件访问。\n\n## macOS Seatbelt 与 Windows Job Object\n在 macOS 上生成临时 Seatbelt profile，在 Windows 上绑定 Job Object 限制进程树与内存上限。\n"),
        ("kb_astmora_triad", "project:astmora", "Triad 三角色自优化架构", "projects/astmora/docs/triad-loop.md",
         "# Triad 三角色自优化架构\n\n## 角色职责\n审校者复盘历史会话并提出改进提案，守门者审核风险边界与最小改动原则，实作者在独立 git worktree 编码并运行真实测试。\n\n## 熔断与晋升\n连续失败 3 次触发熔断保护，验证通过的提案可晋升为经验卡、代码补丁或插件新版本。\n"),
        ("kb_moralink_p2p", "project:moralink", "无 TUN 用户态 QUIC 组网原理", "projects/moralink/docs/quic-mesh.md",
         "# 无 TUN 用户态 QUIC 组网原理\n\n## 零信任身份\n每个节点生成本地 Ed25519 密钥对，经 Hub 交换公网候选地址并完成 NAT 打洞直连，失败自动降级中继。\n\n## 端口转发\n通过用户态多路复用流直接代理 TCP/UDP，免 root 权限、免安装虚拟网卡驱动。\n"),
        ("kb_work_incident", "work", "SQLite 锁冲突事故复盘", "work/incidents/sqlite-lock-postmortem.md",
         "# SQLite 锁冲突事故复盘\n\n## 根因分析\n导入大体积 PDF 资料库时同步持有主库写锁，导致前台对话写入超时。\n\n## 整改措施\n将文档与媒体索引彻底拆分到独立 library.db，并统一设置 WAL 模式与 5000ms busy_timeout。\n"),
        ("kb_rust_async", "default", "Rust Tokio 阻塞任务最佳实践", "knowledge/tech/rust/tokio-blocking.md",
         "# Rust Tokio 阻塞任务最佳实践\n\n## 核心原则\n不要在 async worker 线程里长时间持有 std::sync::Mutex 或执行密集 CPU/磁盘 I/O，应使用 spawn_blocking 隔离。\n"),
        ("kb_k8s_mega", "work", "企业级容器编排参考大全", "work/docs/k8s-mega-guide.md",
         "# 企业级容器编排参考大全\n\n## 第1节 容器网络概览\n容器编排平台通过 CNI 插件管理 Pod 跨主机连通性与网络策略。\n\n## 第2节 存储卷编排\n容器编排集群借助 CSI 驱动对接块存储与分布式文件系统。\n\n## 第3节 弹性伸缩\n容器编排支持基于 CPU 与自定义指标的 HPA 水平扩缩容。\n\n## 第4节 滚动更新\n容器编排默认通过 Deployment 控制 maxSurge 和 maxUnavailable 实现无中断滚动升级。\n\n## 第5节 节点亲和性\n容器编排通过 taint/toleration 与 affinity 规则精细调度工作负载。\n"),
        ("kb_k8s_sec", "work", "容器编排镜像安全加固清单", "work/docs/k8s-image-security.md",
         "# 容器编排镜像安全加固清单\n\n## 最小权限运行\n容器编排生产工作负载必须启用 readOnlyRootFilesystem 并以非 root UID 运行。\n"),
        ("kb_k8s_cost", "work", "容器编排集群成本治理指南", "work/docs/k8s-cost-opt.md",
         "# 容器编排集群成本治理指南\n\n## 闲置回收\n容器编排集群每周扫描低利用率 Pod，结合 VPA 推荐值收敛 request 配额。\n"),
    ];

    let mut kb_id_by_tag: HashMap<&str, String> = HashMap::new();
    for (tag, col, title, path, md) in &kb_seeds {
        let out = store
            .ingest_document(col, title, md, path, "imported", &[])
            .await
            .unwrap();
        kb_id_by_tag.insert(*tag, out.document.id);
    }

    let kb_queries: Vec<(&str, &str, Option<&str>, &str)> = vec![
        ("kq1", "how does Astmora isolate child processes on Linux macOS and Windows", None, "kb_astmora_sandbox"),
        ("kq2", "三角色自进化连续报错多少次会熔断", None, "kb_astmora_triad"),
        ("kq3", "不需要 root 权限和虚拟网卡怎么实现跨网段点对点穿透", None, "kb_moralink_p2p"),
        ("kq4", "导入大文档卡住前台聊天的问题当时是怎么定位和解决的", None, "kb_work_incident"),
        ("kq5", "在异步运行时里跑耗时的同步锁操作要注意什么", None, "kb_rust_async"),
        // Cross-project disambiguation using collection_id!
        ("kq6", "生产发布和回滚怎么校验", Some("project:astmora"), "kb_astmora_deploy"),
        ("kq7", "客户端更新包上传和静默替换流程", Some("project:moralink"), "kb_moralink_deploy"),
        ("kq8", "如何避免容器以 root 权限启动并锁定只读根文件系统", None, "kb_k8s_sec"),
        ("kq9", "怎样回收集群里浪费的 CPU 内存配额降本", None, "kb_k8s_cost"),
    ];

    let mut kb_r1 = 0usize;
    let mut kb_r3 = 0usize;
    let mut kb_rr = 0.0_f64;
    let mut kb_misses = Vec::new();
    for (qid, query, col, expected_tag) in &kb_queries {
        let expected_id = &kb_id_by_tag[*expected_tag];
        let hits = store
            .search_kb(&KnowledgeSearchRequest {
                scope: hub_scope.clone(),
                query: (*query).to_owned(),
                collection_id: col.map(ToOwned::to_owned),
                path_prefix: None,
                limit: 5,
            })
            .await
            .unwrap();
        let pos = hits.iter().position(|h| h.doc_id == *expected_id);
        if let Some(p) = pos {
            if p == 0 {
                kb_r1 += 1;
            }
            if p < 3 {
                kb_r3 += 1;
            }
            kb_rr += 1.0 / ((p + 1) as f64);
        }
        if pos != Some(0) {
            let top1 = hits.first().map(|h| format!("{:.4}:{}", h.score, h.title));
            kb_misses.push(json!({ "qid": qid, "expected": expected_tag, "rank": pos, "top1": top1 }));
        }
    }

    // KB diversity test on "容器编排"
    let kb_div_hits = store
        .search_kb(&KnowledgeSearchRequest {
            scope: hub_scope.clone(),
            query: "容器编排".to_owned(),
            collection_id: Some("work".to_owned()),
            path_prefix: None,
            limit: 5,
        })
        .await
        .unwrap();
    let kb_div_unique: HashSet<String> = kb_div_hits.iter().map(|h| h.doc_id.clone()).collect();

    // Directory-prefix scoping check on live Qwen3-Embedding-4B (first-class `path_prefix` field!)
    let live_path_astmora = store
        .search_kb(&KnowledgeSearchRequest {
            scope: hub_scope.clone(),
            query: "发布流程和回滚校验".to_owned(),
            collection_id: None,
            path_prefix: Some("projects/astmora/".to_owned()),
            limit: 3,
        })
        .await
        .unwrap();
    let live_path_moralink = store
        .search_kb(&KnowledgeSearchRequest {
            scope: hub_scope.clone(),
            query: "发布流程和热更新校验".to_owned(),
            collection_id: None,
            path_prefix: Some("projects/moralink/".to_owned()),
            limit: 3,
        })
        .await
        .unwrap();
    let live_path_scoping_ok = live_path_astmora
        .first()
        .is_some_and(|h| h.doc_id == kb_id_by_tag["kb_astmora_deploy"])
        && live_path_moralink
            .first()
            .is_some_and(|h| h.doc_id == kb_id_by_tag["kb_moralink_deploy"])
        && live_path_astmora
            .iter()
            .all(|h| h.collection_id == "project:astmora")
        && live_path_moralink
            .iter()
            .all(|h| h.collection_id == "project:moralink");

    // KB hard abstention test
    let kb_abstentions = [
        ("ka1", "法式可颂起酥面团黄油折叠温度与发酵湿度"),
        ("ka2", "詹姆斯韦伯望远镜中红外仪器的液氦制冷循环"),
        ("ka3", "宋代青瓷窑变釉料中的铁元素氧化还原反应"),
        ("ka4", "NBA 工资帽奢侈税第二土豪线的交易冻结条款"),
        ("ka5", "PostgreSQL B-Tree 索引膨胀 pg_repack 在线重建"),
    ];
    let mut kb_fp = 0usize;
    let mut kb_fp_details = Vec::new();
    for (aid, aq) in kb_abstentions {
        let hits = store
            .search_kb(&KnowledgeSearchRequest {
                scope: hub_scope.clone(),
                query: aq.to_owned(),
                collection_id: None,
                path_prefix: None,
                limit: 3,
            })
            .await
            .unwrap();
        if !hits.is_empty() {
            kb_fp += 1;
            kb_fp_details.push(json!({
                "aid": aid,
                "hits": hits.len(),
                "top1_score": hits[0].score,
                "top1_title": hits[0].title,
            }));
        }
    }

    let report = json!({
        "bench": "live_qwen3_hard_suite",
        "model": model,
        "memory": {
            "queries": mem_queries.len(),
            "recall_at_1": round3(mem_r1 as f64 / mem_queries.len() as f64),
            "recall_at_3": round3(mem_r3 as f64 / mem_queries.len() as f64),
            "mrr": round3(mem_rr / mem_queries.len() as f64),
            "abstention_fp_rate": round3(mem_fp as f64 / mem_abstentions.len() as f64),
            "misses": mem_misses,
            "fp_details": mem_fp_details,
        },
        "kb": {
            "queries": kb_queries.len(),
            "recall_at_1": round3(kb_r1 as f64 / kb_queries.len() as f64),
            "recall_at_3": round3(kb_r3 as f64 / kb_queries.len() as f64),
            "mrr": round3(kb_rr / kb_queries.len() as f64),
            "diversity_unique_docs_in_top5": kb_div_unique.len(),
            "path_prefix_scoping_ok": live_path_scoping_ok,
            "abstention_fp_rate": round3(kb_fp as f64 / kb_abstentions.len() as f64),
            "misses": kb_misses,
            "fp_details": kb_fp_details,
        }
    });
    println!("BENCH_RESULT_LIVE: {}", serde_json::to_string_pretty(&report).unwrap());

    if strict_asserts_enabled() {
        assert_eq!(mem_r3, mem_queries.len(), "live memory Recall@3 must be 100%");
        assert!(mem_r1 as f64 / mem_queries.len() as f64 >= 0.90, "live memory Recall@1 >= 90%");
        assert_eq!(mem_fp, 0, "live memory abstention FP must be 0: {mem_fp_details:?}");
        assert_eq!(kb_r3, kb_queries.len(), "live KB Recall@3 must be 100%");
        assert!(kb_r1 as f64 / kb_queries.len() as f64 >= 0.90, "live KB Recall@1 >= 90%");
        assert!(kb_div_unique.len() >= 3, "live KB diversity top-5 must span >=3 docs");
        assert!(live_path_scoping_ok, "live path: directory-prefix scoping must disambiguate sibling projects");
        assert_eq!(kb_fp, 0, "live KB abstention FP must be 0: {kb_fp_details:?}");
    }
}

/// Bench 6: ExperienceService in-memory SQ8/F32 VectorSlab at 1,020 x 2560-dim scale
/// (recall precision, warm P50/P95 latency, hard project isolation, abstention, and live upsert/delete coherence).
#[tokio::test]
async fn bench_6_experience_slab_scale_2560d() {
    let endpoint = spawn_deterministic_2560_embed_server().await;
    let dir = tempdir().unwrap();
    let data_dir = dir.path().join(".data");
    let ws_root = dir.path().join("workspace");
    std::fs::create_dir_all(&data_dir).unwrap();
    std::fs::create_dir_all(&ws_root).unwrap();
    let db_path = data_dir.join("exp-scale.db");
    let embedder = Embedder::with_endpoint(&endpoint, "mock-2560", None);
    let store = MindStore::open(&db_path, embedder).unwrap();
    let exp = ExperienceService::new(store.clone(), &data_dir, ws_root.clone()).unwrap();

    // Seed 20 canary experience cards (proj-alpha) + 1,000 distractor cards (proj-alpha & proj-beta) at 2560d!
    let canaries = 20usize;
    let distractors = 1000usize;
    let mut canary_ids = Vec::with_capacity(canaries);
    {
        let mut conn = rusqlite::Connection::open(&db_path).unwrap();
        let tx = conn.transaction().unwrap();
        let now = "2026-06-01T00:00:00Z";
        for k in 0..canaries {
            let id = format!("exp_canary_{k:03}");
            let vec = make_basis_2560(2000 + k, Some(1900 + (k % 50)));
            let blob = encode_vec_bytes(&vec);
            tx.execute(
                "INSERT INTO experience_cards
                 (id, rel_path, title, kind, status, load_policy, projects_json, skills_json, agents_json, devices_json, tags_json,
                  priority, hits, source_session, trigger_text, solution_brief, body_markdown, updated_at)
                 VALUES (?1, ?2, ?3, 'pitfall', 'verified', 'auto', '[\"proj-alpha\"]', '[]', '[]', '[]', '[\"scale\"]',
                         70, 2, 'bench', ?4, ?5, ?6, ?7)",
                params![
                    id,
                    format!("projects/proj-alpha/{id}.md"),
                    format!("Alpha 排障经验 {k}"),
                    format!("异构连接池异常现象 {k}"),
                    format!("改用固定超时参数 alpha_fix_{k}"),
                    format!("## 触发场景\n异构连接池异常现象 {k}\n\n## 解决方案\n改用固定超时参数 alpha_fix_{k}"),
                    now
                ],
            )
            .unwrap();
            tx.execute(
                "INSERT INTO experience_vectors (exp_id, dim, vec_blob, updated_at) VALUES (?1, ?2, ?3, ?4)",
                params![id, DIM_2560 as i64, blob, now],
            )
            .unwrap();
            canary_ids.push((k, id));
        }

        for d in 0..distractors {
            let id = format!("exp_dist_{d:04}");
            let proj = if d % 2 == 0 {
                "[\"proj-alpha\"]"
            } else {
                "[\"proj-beta\"]"
            };
            let vec = make_basis_2560(d % 1750, Some((d * 13 + 7) % 1750));
            let blob = encode_vec_bytes(&vec);
            tx.execute(
                "INSERT INTO experience_cards
                 (id, rel_path, title, kind, status, load_policy, projects_json, skills_json, agents_json, devices_json, tags_json,
                  priority, hits, source_session, trigger_text, solution_brief, body_markdown, updated_at)
                 VALUES (?1, ?2, ?3, 'debug', 'verified', 'auto', ?4, '[]', '[]', '[]', '[\"noise\"]',
                         50, 0, 'bench', ?5, ?6, ?7, ?8)",
                params![
                    id,
                    format!("projects/dist/{id}.md"),
                    format!("常规巡检记录 {d}"),
                    proj,
                    format!("常规日志抖动 {d}"),
                    format!("忽略常规巡检 {d}"),
                    format!("## 触发场景\n常规日志抖动 {d}\n\n## 解决方案\n忽略常规巡检 {d}"),
                    now
                ],
            )
            .unwrap();
            tx.execute(
                "INSERT INTO experience_vectors (exp_id, dim, vec_blob, updated_at) VALUES (?1, ?2, ?3, ?4)",
                params![id, DIM_2560 as i64, blob, now],
            )
            .unwrap();
        }
        tx.commit().unwrap();
    }

    // Cold first query builds the 1,020 x 2560d SQ8 slab (~2.6MB RAM vs ~10.4MB raw SQLite BLOBs)
    let t_cold = Instant::now();
    let cold_hits = exp
        .recall(&ExperienceRecallQuery {
            query: "语义故障排查 CANARY_SLOT_0".to_owned(),
            project: Some("proj-alpha".to_owned()),
            limit: 3,
            ..Default::default()
        })
        .await
        .unwrap();
    let cold_ms = round3(t_cold.elapsed().as_secs_f64() * 1000.0);
    assert_eq!(cold_hits.first().map(|h| h.card.id.as_str()), Some("exp_canary_000"));

    // Warm recall precision + latency (2 rounds x 20 canaries = 40 queries, zero FTS overlap!)
    let mut r1 = 0usize;
    let mut r3 = 0usize;
    let mut rr = 0.0_f64;
    let mut lat_ms = Vec::with_capacity(40);
    for round in 0..2 {
        for (k, expected_id) in &canary_ids {
            let t0 = Instant::now();
            let hits = exp
                .recall(&ExperienceRecallQuery {
                    query: format!("纯向量无字面重合排查 CANARY_SLOT_{k}"),
                    project: Some("proj-alpha".to_owned()),
                    limit: 5,
                    ..Default::default()
                })
                .await
                .unwrap();
            lat_ms.push(t0.elapsed().as_secs_f64() * 1000.0);
            if round == 0 {
                if let Some(pos) = hits.iter().position(|h| h.card.id == *expected_id) {
                    if pos == 0 {
                        r1 += 1;
                    }
                    if pos < 3 {
                        r3 += 1;
                    }
                    rr += 1.0 / ((pos + 1) as f64);
                }
            }
        }
    }

    // Hard cross-project isolation: proj-beta must NEVER receive proj-alpha's canaries!
    let mut cross_project_leaks = 0usize;
    for (k, expected_id) in canary_ids.iter().take(10) {
        let hits = exp
            .recall(&ExperienceRecallQuery {
                query: format!("CANARY_SLOT_{k}"),
                project: Some("proj-beta".to_owned()),
                limit: 5,
                ..Default::default()
            })
            .await
            .unwrap();
        if hits.iter().any(|h| h.card.id == *expected_id) {
            cross_project_leaks += 1;
        }
    }

    // Abstention FP on 10 completely unrelated queries
    let mut fp = 0usize;
    for i in 0..10 {
        let hits = exp
            .recall(&ExperienceRecallQuery {
                query: format!("UNRELATED_NOISE_{i} 深海热液生物群落"),
                project: Some("proj-alpha".to_owned()),
                limit: 3,
                ..Default::default()
            })
            .await
            .unwrap();
        if !hits.is_empty() {
            fp += 1;
        }
    }

    // Incremental slab coherence: live upsert() -> immediately recalled -> delete() -> immediately gone!
    let fresh = exp
        .upsert(UpsertExperienceReq {
            id: Some("exp_live_inc_99".to_owned()),
            title: "热更新新增经验 CANARY_SLOT_99".to_owned(),
            kind: Some("playbook".to_owned()),
            status: Some("verified".to_owned()),
            load: Some("auto".to_owned()),
            projects: vec!["proj-alpha".to_owned()],
            body_markdown: "## 触发场景\n实时增量测试\n\n## 解决方案\n立刻生效".to_owned(),
            ..Default::default()
        })
        .await
        .unwrap();
    let after_upsert = exp
        .recall(&ExperienceRecallQuery {
            query: "无字面重合验证 CANARY_SLOT_99".to_owned(),
            project: Some("proj-alpha".to_owned()),
            limit: 3,
            ..Default::default()
        })
        .await
        .unwrap();
    let upsert_coherent = after_upsert
        .first()
        .is_some_and(|h| h.card.id == fresh.id);
    assert!(exp.delete(&fresh.id).unwrap());
    let after_delete = exp
        .recall(&ExperienceRecallQuery {
            query: "无字面重合验证 CANARY_SLOT_99".to_owned(),
            project: Some("proj-alpha".to_owned()),
            limit: 3,
            ..Default::default()
        })
        .await
        .unwrap();
    let delete_coherent = !after_delete.iter().any(|h| h.card.id == fresh.id);

    let report = json!({
        "bench": "experience_slab_scale_2560d",
        "total_cards": canaries + distractors,
        "dim": DIM_2560,
        "cold_first_query_ms": cold_ms,
        "warm_p50_ms": percentile_ms(&lat_ms, 0.50),
        "warm_p95_ms": percentile_ms(&lat_ms, 0.95),
        "recall_at_1": round3(r1 as f64 / canaries as f64),
        "recall_at_3": round3(r3 as f64 / canaries as f64),
        "mrr": round3(rr / canaries as f64),
        "cross_project_leaks": cross_project_leaks,
        "abstention_fp_rate": round3(fp as f64 / 10.0),
        "incremental_upsert_coherent": upsert_coherent,
        "incremental_delete_coherent": delete_coherent,
    });
    println!("BENCH_RESULT_6: {}", serde_json::to_string_pretty(&report).unwrap());

    if strict_asserts_enabled() {
        assert_eq!(r1, canaries, "Experience slab Recall@1 must be 100%");
        assert_eq!(r3, canaries, "Experience slab Recall@3 must be 100%");
        assert_eq!(cross_project_leaks, 0, "cross-project leak must be 0");
        assert_eq!(fp, 0, "Experience abstention FP must be 0");
        assert!(upsert_coherent, "live upsert must update VectorSlab immediately");
        assert!(delete_coherent, "live delete must evict from VectorSlab immediately");
    }
}

/// Bench 7: Hierarchical KB Tree (`browse_kb_tree`) L0/L1 token compression + first-class
/// `path_prefix` search + batched `reindex_vectors` preserving path-context embeddings.
#[tokio::test]
async fn bench_7_kb_tree_and_batch_reindex() {
    let endpoint = spawn_deterministic_2560_embed_server().await;
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("tree-reindex.db");
    let store = MindStore::open(&db_path, Embedder::with_endpoint(&endpoint, "mock-2560", None)).unwrap();

    store.ensure_collection("proj-alpha", "Alpha 知识库", "Alpha 架构与运维文档", "user", "", false).unwrap();
    store.ensure_collection("proj-beta", "Beta 知识库", "Beta 业务文档", "user", "", false).unwrap();

    let mut total_raw_bytes = 0usize;
    let dirs_and_topics = [
        ("proj-alpha", "projects/alpha/arch", "微服务网关架构"),
        ("proj-alpha", "projects/alpha/ops", "灰度发布与熔断运维"),
        ("proj-alpha", "projects/alpha/runbooks", "数据库故障应急手册"),
        ("proj-beta", "projects/beta/ops", "客户端热更新运维"),
    ];
    let mut doc_ids = Vec::new();
    for (idx, (col, subdir, topic)) in dirs_and_topics.iter().enumerate() {
        for j in 0..6 {
            let path = format!("{subdir}/doc_{j}.md");
            let tag = if idx == 1 && j == 0 {
                "PATH_CTX_TAG_7"
            } else {
                "normal"
            };
            let body = format!(
                "# {topic} #{j}\n\n## 背景与目标\n本文档详细描述 {topic} 第 {j} 号规范，涵盖监控指标、告警阈值、回滚流程与容量规划。\n{}\n\n## 操作清单\n1. 检查健康探针与 Prometheus 延迟分位。\n2. 核对配置文件哈希与目标环境标识 {tag}。\n3. 执行分批发布并观察错误预算消耗情况。\n{}",
                "详细规范补充说明与运维案例分析记录。".repeat(25),
                "巡检核验细则与历史复盘摘要段落。".repeat(20),
            );
            total_raw_bytes += body.len();
            let out = store
                .ingest_document(col, &format!("{topic} #{j}"), &body, &path, "imported", &[])
                .await
                .unwrap();
            doc_ids.push((col.to_string(), path, out.document.id));
        }
    }

    let hub_scope = MemoryScopeContext {
        agent_id: "hub".to_owned(),
        is_hub: true,
        workspace: None,
        owned_projects: Vec::new(),
        skills: Vec::new(),
        device_id: None,
        session_id: "bench7".to_owned(),
    };

    // 1. Root tree browse latency & L0 payload compression ratio
    let t_tree = Instant::now();
    let root_tree = store
        .browse_kb_tree(&KnowledgeTreeRequest {
            scope: hub_scope.clone(),
            collection_id: None,
            path_prefix: None,
            depth: 2,
            include_docs: false,
        })
        .unwrap();
    let root_tree_ms = round3(t_tree.elapsed().as_secs_f64() * 1000.0);
    let root_tree_bytes = serde_json::to_string(&root_tree).unwrap().len();
    let compression_pct = round3((1.0 - (root_tree_bytes as f64 / total_raw_bytes as f64)) * 100.0);

    // 2. Subtree drill-down with L1 overview automatically attached
    let ops_tree = store
        .browse_kb_tree(&KnowledgeTreeRequest {
            scope: hub_scope.clone(),
            collection_id: None,
            path_prefix: Some("projects/alpha/ops".to_owned()),
            depth: 2,
            include_docs: true,
        })
        .unwrap();
    let ops_total_docs = ops_tree["total_docs"].as_u64().unwrap_or(0);
    let ops_include_l1 = ops_tree["include_l1"].as_bool().unwrap_or(false);
    let ops_only_alpha = ops_tree["collections"]
        .as_array()
        .is_some_and(|arr| arr.len() == 1 && arr[0]["collection_id"] == "proj-alpha");

    // 3. First-class `path_prefix` search scoping
    let scoped_hits = store
        .search_kb(&KnowledgeSearchRequest {
            scope: hub_scope.clone(),
            query: "灰度发布与熔断运维".to_owned(),
            collection_id: None,
            path_prefix: Some("projects/alpha/ops".to_owned()),
            limit: 5,
        })
        .await
        .unwrap();
    let first_class_path_prefix_ok = !scoped_hits.is_empty()
        && scoped_hits.iter().all(|h| h.collection_id == "proj-alpha");

    // 4. Batched `reindex_vectors(true)` preserves `[collection_id · source_path]` path-context!
    // Ingest a special doc whose PATH (not body) contains `PATH_CTX_TAG_42`, then wipe vectors & force reindex!
    let path_tag_doc = store
        .ingest_document(
            "proj-alpha",
            "纯路径语义校验文档",
            "# 概述\n普通通用运维步骤说明文档。",
            "projects/alpha/ops/PATH_CTX_TAG_42_guide.md",
            "imported",
            &[],
        )
        .await
        .unwrap();
    {
        let conn = rusqlite::Connection::open(&db_path).unwrap();
        conn.execute("DELETE FROM kb_vectors", []).unwrap();
        conn.execute(
            "DELETE FROM kb_sections_fts WHERE doc_id = ?1",
            params![path_tag_doc.document.id],
        )
        .unwrap();
    }
    let t_reindex = Instant::now();
    let reindex_res = store.reindex_vectors(true).await.unwrap();
    let reindex_ms = round3(t_reindex.elapsed().as_secs_f64() * 1000.0);
    let kb_reindexed = reindex_res["kb_sections_reindexed"].as_u64().unwrap_or(0);

    // Pure vector search for `PATH_CTX_TAG_42` succeeds ONLY if `reindex_vectors` preserved `source_path` in embedding!
    let after_reindex_hits = store
        .search_kb(&KnowledgeSearchRequest {
            scope: hub_scope.clone(),
            query: "无字面重合 PATH_CTX_TAG_42 路径校验".to_owned(),
            collection_id: None,
            path_prefix: None,
            limit: 3,
        })
        .await
        .unwrap();
    let reindex_preserved_path_ctx = after_reindex_hits
        .first()
        .is_some_and(|h| h.doc_id == path_tag_doc.document.id);

    let report = json!({
        "bench": "kb_tree_and_batch_reindex",
        "docs": 25,
        "total_raw_bytes": total_raw_bytes,
        "root_tree_bytes": root_tree_bytes,
        "l0_compression_pct": compression_pct,
        "root_tree_ms": root_tree_ms,
        "ops_subtree_docs": ops_total_docs,
        "ops_include_l1": ops_include_l1,
        "ops_only_alpha": ops_only_alpha,
        "first_class_path_prefix_ok": first_class_path_prefix_ok,
        "kb_sections_reindexed": kb_reindexed,
        "reindex_ms": reindex_ms,
        "reindex_preserved_path_ctx": reindex_preserved_path_ctx,
    });
    println!("BENCH_RESULT_7: {}", serde_json::to_string_pretty(&report).unwrap());

    if strict_asserts_enabled() {
        assert!(compression_pct >= 90.0, "root kb_tree L0 payload reduction must be >= 90%, got {compression_pct}%");
        assert_eq!(ops_total_docs, 6, "projects/alpha/ops subtree must have exactly 6 docs");
        assert!(ops_include_l1, "narrowed subtree with <=15 docs must include L1 overview");
        assert!(ops_only_alpha, "subtree drill-down must isolate proj-alpha only");
        assert!(first_class_path_prefix_ok, "first-class path_prefix search must filter cleanly");
        assert!(kb_reindexed >= 48, "batch reindex must rebuild all sections");
        assert!(reindex_preserved_path_ctx, "reindex_vectors must preserve [collection_id · source_path] embedding context");
    }
}

/// Bench 8: Zero-Trust Standalone Library MCP Endpoint (`POST /api/library/mcp`) E2E verification
/// + `recall_memories_debug` vs `recall_memories` Round-2 scoring parity.
#[tokio::test]
async fn bench_8_library_mcp_e2e_and_debug_parity() {
    let dir = tempdir().unwrap();
    let data_dir = dir.path().join(".data");
    let ws_root = dir.path().join("workspace");
    std::fs::create_dir_all(&data_dir).unwrap();
    std::fs::create_dir_all(&ws_root).unwrap();

    let paths = DataPaths::new(&data_dir, data_dir.join("core-mem.db"));
    let core_mem = MemoryStore::open(paths).unwrap();
    let core_emb = MemoryEmbedder::disabled();
    let lib = LibraryEngine::open(data_dir.clone(), ws_root.clone(), core_mem, core_emb, false)
        .unwrap();

    // Seed KB doc, Experience card, and MindStore memories
    let store = lib.state().store.clone();
    store
        .ensure_collection("docs", "工程手册", "内部开发规范", "user", "", false)
        .unwrap();
    let kb_doc = store
        .ingest_document(
            "docs",
            "支付网关熔断指南",
            "# 支付网关熔断指南\n\n## 熔断阈值\n错误率超过 5% 或 P99 超过 800ms 时自动开启熔断保护，持续 30 秒后半开探测。",
            "projects/pay/ops/circuit-breaker.md",
            "imported",
            &[],
        )
        .await
        .unwrap();
    lib.state()
        .experiences
        .upsert(UpsertExperienceReq {
            id: Some("exp_mcp_pay_01".to_owned()),
            title: "支付网关超时重试避坑".to_owned(),
            kind: Some("pitfall".to_owned()),
            status: Some("verified".to_owned()),
            load: Some("auto".to_owned()),
            projects: vec!["pay".to_owned()],
            body_markdown: "## 触发场景\n支付回调超时触发重试导致重复扣款\n\n## 解决方案\n必须携带幂等键 idempotency_key 并在 Redis 锁 120s。".to_owned(),
            ..Default::default()
        })
        .await
        .unwrap();

    // Verify `recall_memories_debug` parity with `recall_memories`
    let hub_scope = MemoryScopeContext {
        agent_id: "hub".to_owned(),
        is_hub: true,
        workspace: None,
        owned_projects: Vec::new(),
        skills: Vec::new(),
        device_id: None,
        session_id: "bench8".to_owned(),
    };
    store
        .write_memory_reconciled(
            &MemoryWriteRequest {
                scope: hub_scope.clone(),
                content: "支付网关核心规则：所有扣款请求必须携带全局幂等键 idempotency_key".to_owned(),
                kind: "procedural".to_owned(),
                target_scope: Some("user".to_owned()),
                origin: "user_explicit".to_owned(),
                tier: "hot".to_owned(),
                pinned: Some(true),
                evidence_quote: None,
            },
            None,
            "user",
            None,
        )
        .await
        .unwrap();
    let recall_req = MemoryRecallRequest {
        scope: hub_scope.clone(),
        query: "支付网关 幂等键".to_owned(),
        requested_scope: None,
        include_historical: false,
        limit: 5,
    };
    let prod_hits = store.recall_memories(&recall_req).await.unwrap();
    let debug_val = store.recall_memories_debug(&recall_req).await.unwrap();
    let debug_rows = debug_val["results"].as_array().unwrap();
    assert_eq!(prod_hits.len(), debug_rows.len(), "debug and prod recall count must match");
    assert_eq!(
        prod_hits[0].id,
        debug_rows[0]["id"].as_str().unwrap(),
        "debug and prod top-1 ID must match"
    );
    let prod_score = (prod_hits[0].score as f64 * 10000.0).round() / 10000.0;
    let dbg_score = debug_rows[0]["breakdown"]["final_score"].as_f64().unwrap();
    assert!(
        (prod_score - dbg_score).abs() <= 0.0005,
        "debug final_score ({dbg_score}) must match prod ({prod_score})"
    );
    // Abstention parity
    let noise_req = MemoryRecallRequest {
        scope: hub_scope.clone(),
        query: "深海热泉微生物光合作用".to_owned(),
        requested_scope: None,
        include_historical: false,
        limit: 5,
    };
    assert!(store.recall_memories(&noise_req).await.unwrap().is_empty());
    assert!(store.recall_memories_debug(&noise_req).await.unwrap()["results"]
        .as_array()
        .unwrap()
        .is_empty());

    // Build authenticated Library router with auth_token
    let mut state = lib.state().clone();
    state.auth_token = Some("mcp-secret-token-2026".to_owned());
    let app = library_router(state);

    let call_mcp = |app: Router, uri: &'static str, token: Option<&'static str>, body: Value| async move {
        let mut builder = Request::post(uri).header(header::CONTENT_TYPE, "application/json");
        if let Some(t) = token {
            builder = builder.header(header::AUTHORIZATION, format!("Bearer {t}"));
        }
        let req = builder
            .body(Body::from(serde_json::to_vec(&body).unwrap()))
            .unwrap();
        let resp = app.oneshot(req).await.unwrap();
        let status = resp.status();
        let bytes = axum::body::to_bytes(resp.into_body(), 1024 * 1024)
            .await
            .unwrap();
        let json_val: Value = if bytes.is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(&bytes).unwrap_or(Value::Null)
        };
        (status, json_val)
    };

    // 1. Unauthorized rejected (401 + -32001)
    let (st_unauth, body_unauth) = call_mcp(
        app.clone(),
        "/mcp",
        None,
        json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {} }),
    )
    .await;
    assert_eq!(st_unauth, StatusCode::UNAUTHORIZED);
    assert_eq!(body_unauth["error"]["code"], json!(-32001));

    // 2. Initialize + Notification
    let (st_init, body_init) = call_mcp(
        app.clone(),
        "/mcp",
        Some("mcp-secret-token-2026"),
        json!({ "jsonrpc": "2.0", "id": 2, "method": "initialize", "params": {} }),
    )
    .await;
    assert_eq!(st_init, StatusCode::OK);
    assert_eq!(body_init["result"]["serverInfo"]["name"], "astmora-library-mcp");
    let (st_notif, _) = call_mcp(
        app.clone(),
        "/mcp",
        Some("mcp-secret-token-2026"),
        json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }),
    )
    .await;
    assert_eq!(st_notif, StatusCode::ACCEPTED);

    // 3. tools/list RW (6 tools, ZERO execution/shell/plugin tools) vs RO (5 tools, no memory_write)
    let (_, rw_list) = call_mcp(
        app.clone(),
        "/mcp",
        Some("mcp-secret-token-2026"),
        json!({ "jsonrpc": "2.0", "id": 3, "method": "tools/list" }),
    )
    .await;
    let rw_names: Vec<String> = rw_list["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|t| t["name"].as_str().map(ToOwned::to_owned))
        .collect();
    assert_eq!(rw_names.len(), 6, "RW Library MCP must expose 6 data-plane tools: {rw_names:?}");
    for forbidden in ["bash", "write", "edit", "mcp_call", "capability_registry"] {
        assert!(!rw_names.contains(&forbidden.to_owned()), "forbidden execution tool leaked: {forbidden}");
    }

    let (_, ro_list) = call_mcp(
        app.clone(),
        "/mcp?ro=1",
        Some("mcp-secret-token-2026"),
        json!({ "jsonrpc": "2.0", "id": 4, "method": "tools/list" }),
    )
    .await;
    let ro_names: Vec<String> = ro_list["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|t| t["name"].as_str().map(ToOwned::to_owned))
        .collect();
    assert_eq!(ro_names.len(), 5, "RO Library MCP must omit memory_write: {ro_names:?}");
    assert!(!ro_names.contains(&"memory_write".to_owned()));

    // 4. RO blocks memory_write, and unknown/execution tool `bash` returns -32602
    let (_, ro_write) = call_mcp(
        app.clone(),
        "/mcp?ro=1",
        Some("mcp-secret-token-2026"),
        json!({
            "jsonrpc": "2.0", "id": 5, "method": "tools/call",
            "params": { "name": "memory_write", "arguments": { "content": "should fail" } }
        }),
    )
    .await;
    assert_eq!(ro_write["result"]["isError"], json!(true));

    let (_, bash_try) = call_mcp(
        app.clone(),
        "/mcp",
        Some("mcp-secret-token-2026"),
        json!({
            "jsonrpc": "2.0", "id": 6, "method": "tools/call",
            "params": { "name": "bash", "arguments": { "command": "whoami" } }
        }),
    )
    .await;
    assert_eq!(bash_try["error"]["code"], json!(-32602));

    // 5. Full E2E tool calls: memory_write -> memory_recall, kb_tree -> kb_search(path_prefix) -> kb_read_section, experience_recall
    let (_, mw_res) = call_mcp(
        app.clone(),
        "/mcp",
        Some("mcp-secret-token-2026"),
        json!({
            "jsonrpc": "2.0", "id": 7, "method": "tools/call",
            "params": {
                "name": "memory_write",
                "arguments": {
                    "content": "外部 MCP 写入测试：Astmora 发布前必须跑通 retrieval_benchmark",
                    "scope": "user",
                    "kind": "rule",
                    "pinned": true
                }
            }
        }),
    )
    .await;
    assert_eq!(mw_res["result"]["isError"], json!(false));

    let (_, mr_res) = call_mcp(
        app.clone(),
        "/mcp",
        Some("mcp-secret-token-2026"),
        json!({
            "jsonrpc": "2.0", "id": 8, "method": "tools/call",
            "params": { "name": "memory_recall", "arguments": { "query": "retrieval_benchmark 发布前" } }
        }),
    )
    .await;
    assert_eq!(mr_res["result"]["isError"], json!(false));
    let mr_text = mr_res["result"]["content"][0]["text"].as_str().unwrap();
    assert!(mr_text.contains("retrieval_benchmark"));

    let (_, tree_res) = call_mcp(
        app.clone(),
        "/mcp",
        Some("mcp-secret-token-2026"),
        json!({
            "jsonrpc": "2.0", "id": 9, "method": "tools/call",
            "params": { "name": "kb_tree", "arguments": { "path_prefix": "projects/pay/ops" } }
        }),
    )
    .await;
    assert_eq!(tree_res["result"]["isError"], json!(false));
    assert!(tree_res["result"]["content"][0]["text"]
        .as_str()
        .unwrap()
        .contains("支付网关熔断指南"));

    let (_, kbs_res) = call_mcp(
        app.clone(),
        "/mcp",
        Some("mcp-secret-token-2026"),
        json!({
            "jsonrpc": "2.0", "id": 10, "method": "tools/call",
            "params": {
                "name": "kb_search",
                "arguments": { "query": "熔断阈值 800ms", "path_prefix": "projects/pay/ops" }
            }
        }),
    )
    .await;
    assert_eq!(kbs_res["result"]["isError"], json!(false));
    assert!(kbs_res["result"]["content"][0]["text"]
        .as_str()
        .unwrap()
        .contains(&kb_doc.document.id));

    let (_, kbr_res) = call_mcp(
        app.clone(),
        "/mcp",
        Some("mcp-secret-token-2026"),
        json!({
            "jsonrpc": "2.0", "id": 11, "method": "tools/call",
            "params": {
                "name": "kb_read_section",
                "arguments": { "doc_id": kb_doc.document.id, "heading_query": "熔断阈值" }
            }
        }),
    )
    .await;
    assert_eq!(kbr_res["result"]["isError"], json!(false));
    assert!(kbr_res["result"]["content"][0]["text"]
        .as_str()
        .unwrap()
        .contains("30 秒后半开探测"));

    let (_, exp_res) = call_mcp(
        app.clone(),
        "/mcp?project=pay",
        Some("mcp-secret-token-2026"),
        json!({
            "jsonrpc": "2.0", "id": 12, "method": "tools/call",
            "params": {
                "name": "experience_recall",
                "arguments": { "query": "重复扣款 超时重试" }
            }
        }),
    )
    .await;
    assert_eq!(exp_res["result"]["isError"], json!(false));
    assert!(exp_res["result"]["content"][0]["text"]
        .as_str()
        .unwrap()
        .contains("exp_mcp_pay_01"));

    let report = json!({
        "bench": "library_mcp_e2e_and_debug_parity",
        "debug_prod_score_parity": true,
        "auth_401_enforced": true,
        "rw_tool_count": rw_names.len(),
        "ro_tool_count": ro_names.len(),
        "zero_trust_data_plane_only": true,
        "all_6_mcp_tools_e2e_ok": true,
    });
    println!("BENCH_RESULT_8: {}", serde_json::to_string_pretty(&report).unwrap());
}

/// Bench 9 (Live Qwen3-Embedding-4B): Empirically measures real batched `reindex_vectors`,
/// `ExperienceService` VectorSlab live semantic recall + abstention, and `kb_tree` + `path_prefix`.
#[tokio::test]
#[ignore]
async fn bench_9_live_qwen3_batch_reindex_and_exp_slab() {
    let endpoint = std::env::var("ASTMORA_EMBED_ENDPOINT")
        .unwrap_or_else(|_| "http://192.168.31.104:11435/v1".to_owned());
    let model = std::env::var("ASTMORA_EMBED_MODEL")
        .unwrap_or_else(|_| "qwen3-embedding-4b".to_owned());
    let embedder = Embedder::with_endpoint(&endpoint, &model, None);
    let probe = embedder.embed("connectivity check").await;
    assert!(probe.len() >= 1024, "live embedder unavailable at {endpoint} ({model})");

    let dir = tempdir().unwrap();
    let data_dir = dir.path().join(".data");
    let ws_root = dir.path().join("workspace");
    std::fs::create_dir_all(&data_dir).unwrap();
    std::fs::create_dir_all(&ws_root).unwrap();
    let db_path = data_dir.join("live-b9.db");
    let store = MindStore::open(&db_path, embedder.clone()).unwrap();
    let exp = ExperienceService::new(store.clone(), &data_dir, ws_root.clone()).unwrap();

    // 1. Seed 16 KB docs (32 sections) and compare batched `reindex_vectors(true)` throughput
    store.ensure_collection("ops", "运维与研发手册", "线上服务运维与调优", "user", "", false).unwrap();
    for i in 0..16 {
        let md = format!(
            "# 服务模块 {i} 运维规范\n\n## 容量与限流\n模块 {i} 网关令牌桶上限设为 {} RPS，突发系数 1.5。\n\n## 故障回滚\n若错误率超过 1%，立即切回上一版蓝绿镜像并校验健康探针。",
            500 + i * 50
        );
        store
            .ingest_document("ops", &format!("服务模块 {i} 运维规范"), &md, &format!("services/mod-{i:02}/ops.md"), "imported", &[])
            .await
            .unwrap();
    }
    // Measure COLD (fresh empty-cache Embedder) batched `reindex_vectors(true)` on live Qwen3-4B!
    let cold_store = MindStore::open(&db_path, Embedder::with_endpoint(&endpoint, &model, None)).unwrap();
    let t_batch_reindex = Instant::now();
    let reindex_out = cold_store.reindex_vectors(true).await.unwrap();
    let batch_reindex_ms = round3(t_batch_reindex.elapsed().as_secs_f64() * 1000.0);
    let secs_reindexed = reindex_out["kb_sections_reindexed"].as_u64().unwrap_or(0);

    // 2. Seed 8 realistic Experience cards for `astmora` and test live Qwen3-4B semantic paraphrase recall + abstention
    let exp_seed = [
        ("exp_live_1", "Java 21 导致 Mockito inline mock 崩溃", "在执行 mvn test 时抛出 ByteBuddy / Mockito Agent 初始化失败", "必须显式导出 JAVA_HOME=/usr/lib/jvm/java-17-openjdk"),
        ("exp_live_2", "Cargo 并发构建抢占 target 文件锁卡死", "多个子任务同时运行 cargo test 或 cargo check 导致长时间 Blocking waiting for file lock", "所有 cargo 命令必须严格串行执行，禁止并发"),
        ("exp_live_3", "Android Scrcpy 虚拟屏输入法无法输入中文", "在独立虚拟屏操作微信/钉钉时 adb shell input text 丢弃中文字符", "使用剪贴板注入或专用中文输入法广播替代 input text"),
        ("exp_live_4", "SQLite WAL 文件在长读事务下无限膨胀", "磁盘空间持续增长且 sqlite-wal 超过数 GB 无法 checkpoint", "确保所有读连接及时释放语句并在低峰执行 PRAGMA wal_checkpoint(TRUNCATE)"),
        ("exp_live_5", "Nginx SSE 流式响应被缓冲导致前端卡顿", "后端推送 Server-Sent Events 但浏览器要等几十秒才一次性收到", "在 Nginx location 中设置 proxy_buffering off 与 X-Accel-Buffering: no"),
        ("exp_live_6", "Tauri 静态前端资源在 release 包中 404", "开发环境正常但打包后页面空白并报 custom-protocol 资产缺失", "构建 desktop release 必须启用 --features custom-protocol 且先执行 frontend build"),
    ];
    for (id, title, trig, sol) in exp_seed {
        exp.upsert(UpsertExperienceReq {
            id: Some(id.to_owned()),
            title: title.to_owned(),
            kind: Some("pitfall".to_owned()),
            status: Some("verified".to_owned()),
            load: Some("auto".to_owned()),
            projects: vec!["astmora".to_owned()],
            body_markdown: format!("## 触发场景\n{trig}\n\n## 解决方案\n{sol}"),
            ..Default::default()
        })
        .await
        .unwrap();
    }

    let exp_queries = [
        ("跑单测时 ByteBuddy 初始化异常报错怎么办", "exp_live_1"),
        ("为什么编译命令一直卡在等待文件锁不动", "exp_live_2"),
        ("虚拟显示器里自动化打不出汉字怎么解决", "exp_live_3"),
        ("数据库日志 wal 文件越来越大占满硬盘", "exp_live_4"),
        ("流式接口输出被反向代理攒成一大块不实时推送", "exp_live_5"),
        ("桌面客户端打正式包之后打开白屏找不到静态文件", "exp_live_6"),
    ];
    let mut exp_r1 = 0usize;
    let mut exp_r3 = 0usize;
    let mut exp_rr = 0.0_f64;
    let mut exp_lat_ms = Vec::new();
    for (q, expected) in exp_queries {
        let t0 = Instant::now();
        let hits = exp
            .recall(&ExperienceRecallQuery {
                query: q.to_owned(),
                project: Some("astmora".to_owned()),
                limit: 3,
                ..Default::default()
            })
            .await
            .unwrap();
        exp_lat_ms.push(t0.elapsed().as_secs_f64() * 1000.0);
        if let Some(pos) = hits.iter().position(|h| h.card.id == expected) {
            if pos == 0 {
                exp_r1 += 1;
            }
            if pos < 3 {
                exp_r3 += 1;
            }
            exp_rr += 1.0 / ((pos + 1) as f64);
        }
    }

    let exp_noise = [
        "法式黄油可颂面包烤制温度曲线",
        "宋代龙泉窑青瓷的烧制还原气氛",
        "南极企鹅迁徙路径与冰盖融化模型",
        "古典吉他尼龙弦标准定音频率表",
    ];
    let mut exp_fp = 0usize;
    for nq in exp_noise {
        let hits = exp
            .recall(&ExperienceRecallQuery {
                query: nq.to_owned(),
                project: Some("astmora".to_owned()),
                limit: 3,
                ..Default::default()
            })
            .await
            .unwrap();
        if !hits.is_empty() {
            exp_fp += 1;
        }
    }

    let report = json!({
        "bench": "live_qwen3_batch_reindex_and_exp_slab",
        "model": model,
        "dim": probe.len(),
        "kb_sections_reindexed": secs_reindexed,
        "batch_reindex_total_ms": batch_reindex_ms,
        "batch_reindex_ms_per_section": round3(batch_reindex_ms / secs_reindexed.max(1) as f64),
        "experience_queries": exp_queries.len(),
        "experience_recall_at_1": round3(exp_r1 as f64 / exp_queries.len() as f64),
        "experience_recall_at_3": round3(exp_r3 as f64 / exp_queries.len() as f64),
        "experience_mrr": round3(exp_rr / exp_queries.len() as f64),
        "experience_abstention_fp_rate": round3(exp_fp as f64 / exp_noise.len() as f64),
        "experience_warm_p50_ms": percentile_ms(&exp_lat_ms, 0.50),
    });
    println!("BENCH_RESULT_9_LIVE: {}", serde_json::to_string_pretty(&report).unwrap());

    if strict_asserts_enabled() {
        assert!(secs_reindexed >= 32, "expected >=32 sections reindexed");
        assert_eq!(exp_r1, exp_queries.len(), "live Qwen3 experience Recall@1 must be 100%");
        assert_eq!(exp_r3, exp_queries.len(), "live Qwen3 experience Recall@3 must be 100%");
        assert_eq!(exp_fp, 0, "live Qwen3 experience abstention FP must be 0");
    }
}
