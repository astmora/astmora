//! 6-Dimension Bilingual / Chinese LongMemEval-Style Cognitive Benchmark Suite (36 Cases):
//! 1. Single-Hop Information Extraction + Provenance (6 cases)
//! 2. Multi-Hop Bi-Temporal Relation Graph & Cross-Session Reasoning (6 cases)
//! 3. Knowledge Updates (Supersede), Sleep-Time Deduplication & LLM Topic Reflection (6 cases)
//! 4. Temporal Window Reasoning (Today / Yesterday / Last Week / Explicit Month / Relative Days) (6 cases)
//! 5. Multi-Turn Coreference Resolution & User-Correction Negative Feedback Loop (6 cases)
//! 6. Abstention, Cross-Encoder Negation Reranking & Rich Document Tree Ingestion (6 cases)

use std::{
    sync::{Arc, Mutex},
    time::Duration,
};

use async_trait::async_trait;
use axum::{routing::post, Json, Router};
use chrono::{Duration as ChronoDuration, TimeZone, Utc};
use rusqlite::params;
use serde_json::{json, Value};
use tempfile::tempdir;

use astmora_core::{
    capability::CapabilityRegistry,
    domain::{
        open_shared_sqlite, AgentStore, ArchiveStore, DataPaths, HubTaskStore, SessionStore,
        HUB_AGENT_ID, MAIN_SESSION_ID,
    },
    llm::{AcpRuntime, CompletionRequest, CompletionResponse, LlmClient, LlmError, LlmStreamEvent},
    memory::{
        apply_rerank_scores, contextualize_recall_query, detect_user_correction_intent,
        parse_temporal_query, MemoryKind, MemoryReranker, MemoryScope, MemoryStore, MemoryTier,
        MemoryWriteOptions,
    },
    runtime::{CompactPolicy, Runtime, TurnRequest},
};
use astmora_server::library::{embedding::Embedder, store::MindStore};

struct MockCognitiveLlm {
    recorded: Arc<Mutex<Vec<CompletionRequest>>>,
    canned_reply: Arc<Mutex<String>>,
}

#[async_trait]
impl LlmClient for MockCognitiveLlm {
    async fn complete(
        &self,
        req: CompletionRequest,
        _on_event: Option<tokio::sync::mpsc::UnboundedSender<LlmStreamEvent>>,
        _cancel: Option<&mut tokio::sync::watch::Receiver<bool>>,
    ) -> Result<CompletionResponse, LlmError> {
        self.recorded.lock().unwrap().push(req.clone());
        let sys = req
            .messages
            .first()
            .map(|m| m.content.as_str())
            .unwrap_or("");
        let content = if sys.contains("Sleep-Time Memory Reflector") {
            json!({
                "should_reflect": true,
                "kind": "rule",
                "content": "支付网关 `pay-core` 统一部署在 prod-eu 集群，监听 8443 TLS 端口，依赖 Redis Sentinel 与 Postgres 连接池上限 64。"
            })
            .to_string()
        } else if sys.contains("Sleep-Time Memory Consolidator") {
            json!({
                "action": "merge",
                "keep_id": "A",
                "merged_content": "生产发布前必须执行 cargo test 并验证 /healthz 返回 200 后再切流。"
            })
            .to_string()
        } else {
            self.canned_reply.lock().unwrap().clone()
        };
        Ok(CompletionResponse {
            id: "resp-mock".to_owned(),
            provider_id: "mock".to_owned(),
            model: req.model,
            content,
            thinking: String::new(),
            tool_calls: Vec::new(),
            responses_output: Vec::new(),
            usage: None,
            cache_creation_tokens: None,
        })
    }
}

async fn spawn_mock_rerank_server() -> String {
    async fn handle_rerank(Json(body): Json<Value>) -> Json<Value> {
        let query = body["query"].as_str().unwrap_or("").to_lowercase();
        let docs = body["documents"].as_array().cloned().unwrap_or_default();
        let results: Vec<Value> = docs
            .iter()
            .enumerate()
            .map(|(i, d)| {
                let text = d.as_str().unwrap_or("");
                let score = if query.contains("jdk") {
                    if text.contains("禁止 JDK 21") && text.contains("JDK 17") {
                        0.96
                    } else if text.contains("JDK 21") {
                        0.11
                    } else {
                        0.02
                    }
                } else if query.contains("redis") {
                    if text.contains("禁用 KEYS *") {
                        0.93
                    } else {
                        0.08
                    }
                } else {
                    0.04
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
    format!("http://{addr}/v1")
}

#[tokio::test]
async fn longmemeval_6dim_36cases_cognitive_suite() {
    let tmp = tempdir().unwrap();
    let data_dir = tmp.path().join(".data");
    let ws_root = tmp.path().join("workspace");
    std::fs::create_dir_all(&ws_root).unwrap();

    let paths = DataPaths::with_workspace(&data_dir, data_dir.join("astmora.db"), &ws_root);
    let shared_db = open_shared_sqlite(paths.db_path()).unwrap();
    let store = MemoryStore::from_shared(paths.clone(), shared_db.clone()).unwrap();
    let scope = MemoryScope::Domain("enterprise-eval".into());
    let scopes = vec![scope.as_key()];

    let mut dim_scores: Vec<(&str, usize, usize)> = Vec::new();

    // =========================================================================
    // DIM 1: Single-Hop Extraction & Provenance (6 cases)
    // =========================================================================
    let mut d1_pass = 0usize;
    let d1_facts = [
        (
            "s1-1",
            "财务报销单据统一归档在 MinIO 桶 `finance-receipts-2026` 中",
            "财务报销单据 MinIO 桶",
            "finance-receipts-2026",
        ),
        (
            "s1-2",
            "移动端 Android 发版签名密钥库路径位于 `/opt/keys/astmora-release.jks`",
            "Android 发版签名密钥库路径",
            "astmora-release.jks",
        ),
        (
            "s1-3",
            "主人习惯所有技术设计方案先给出结论与权衡对比表，再展开实现细节",
            "主人技术设计方案习惯",
            "结论与权衡对比表",
        ),
        (
            "s1-4",
            "客户华东区医疗影像集群的专线 VPN 网关地址为 `10.88.24.1`",
            "华东区医疗影像 VPN 网关",
            "10.88.24.1",
        ),
        (
            "s1-5",
            "Rust workspace 发布构建禁止开启 `--all-features`，需按平台显式选择 feature",
            "Rust workspace 发布构建 feature 规则",
            "--all-features",
        ),
        (
            "s1-6",
            "每周五 18:00 触发一次自动全量备份脚本 `backup_vault_nas.sh`",
            "自动全量备份脚本时间",
            "backup_vault_nas.sh",
        ),
    ];
    for (idx, (sid, content, query, expected)) in d1_facts.iter().enumerate() {
        let (rec, _, _) = store
            .write_memory_with_options(
                &scope,
                MemoryKind::Fact,
                content,
                MemoryTier::Archive,
                MemoryWriteOptions {
                    source_session_id: Some((*sid).to_owned()),
                    source_seq: Some((idx + 10) as i64),
                    evidence_quote: Some(format!("quote:{sid}")),
                    ..Default::default()
                },
            )
            .unwrap();
        let hits = store.recall(query, Some(&scopes), 3).unwrap();
        if hits.first().is_some_and(|h| {
            h.id == rec.id
                && h.content.contains(expected)
                && h.source_session_id.as_deref() == Some(*sid)
                && h.source_seq == Some((idx + 10) as i64)
        }) {
            d1_pass += 1;
        }
    }
    dim_scores.push(("1. Single-Hop & Provenance", d1_pass, 6));

    // =========================================================================
    // DIM 2: Multi-Hop Bi-Temporal Relation Graph Reasoning (6 cases)
    // =========================================================================
    let mut d2_pass = 0usize;
    let chains = [
        (
            "`order-svc` 依赖 `mysql-order-01` 主库",
            "`mysql-order-01` 监听 3309 端口",
            "`order-svc` 端口",
            "3309",
        ),
        (
            "`search-proxy` 连接 `qdrant-west` 向量节点",
            "`qdrant-west` 运行在 `gpu-node-09` 主机",
            "`search-proxy` 运行在哪个主机",
            "gpu-node-09",
        ),
        (
            "`voice-bridge` 依赖 `turn-relay-hk` 中继",
            "`turn-relay-hk` 绑定 3478 UDP 端口",
            "`voice-bridge` 端口",
            "3478",
        ),
        (
            "`audit-worker` 使用 `kafka-audit` 队列",
            "`kafka-audit` 位于 `dc-shanghai-b` 机房",
            "`audit-worker` 位于哪个机房",
            "dc-shanghai-b",
        ),
        (
            "`checkout-edge` connects to `redis-cart-prod`",
            "`redis-cart-prod` listens on 6389",
            "`checkout-edge` port",
            "6389",
        ),
        (
            "`ml-trainer` deployed on `cluster-h100`",
            "`cluster-h100` uses `infiniband-fabric-2`",
            "`ml-trainer` network fabric",
            "infiniband-fabric-2",
        ),
    ];
    for (hop1_txt, hop2_txt, query, expected) in chains {
        store
            .write_memory(&scope, MemoryKind::Fact, hop1_txt, MemoryTier::Archive)
            .unwrap();
        store
            .write_memory(&scope, MemoryKind::Fact, hop2_txt, MemoryTier::Archive)
            .unwrap();
        let hits = store.recall(query, Some(&scopes), 5).unwrap();
        if hits.iter().any(|h| h.content.contains(expected)) {
            d2_pass += 1;
        }
    }
    dim_scores.push(("2. Multi-Hop Relation Graph", d2_pass, 6));

    // =========================================================================
    // DIM 3: Knowledge Updates, Sleep Deduplication & LLM Topic Reflection (6 cases)
    // =========================================================================
    let mut d3_pass = 0usize;
    // Case 3.1-3.3: 3 multi-hop/single-hop supersede updates must NEVER return obsolete values
    let updates = [
        (
            "`auth-gateway` 监听 7001 端口",
            "`auth-gateway` 监听 7443 端口",
            "`auth-gateway` 端口",
            "7443",
            "7001",
        ),
        (
            "前端包管理器 `nabe-admin` 使用 yarn",
            "前端包管理器 `nabe-admin` 改为 pnpm >= 8.6",
            "`nabe-admin` 包管理器",
            "pnpm",
            "yarn",
        ),
        (
            "默认推理模型 `embed-node` 使用 bge-large",
            "默认推理模型 `embed-node` 迁移到 Qwen3-Embedding-4B",
            "`embed-node` 推理模型",
            "Qwen3-Embedding-4B",
            "bge-large",
        ),
    ];
    for (old_txt, new_txt, q, want, forbid) in updates {
        let old = store
            .write_memory(&scope, MemoryKind::Fact, old_txt, MemoryTier::Archive)
            .unwrap();
        store
            .write_memory_with_options(
                &scope,
                MemoryKind::Fact,
                new_txt,
                MemoryTier::Archive,
                MemoryWriteOptions {
                    supersede_id: Some(old.id),
                    ..Default::default()
                },
            )
            .unwrap();
        let hits = store.recall(q, Some(&scopes), 3).unwrap();
        if hits.iter().any(|h| h.content.contains(want))
            && !hits.iter().any(|h| h.content.contains(forbid))
        {
            d3_pass += 1;
        }
    }
    // Case 3.4: 0-Token sleep-time near-duplicate auto merge (>=0.96)
    let dup_scope = MemoryScope::Domain("eval-sleep-dup".into());
    let da = store
        .write_memory(
            &dup_scope,
            MemoryKind::Fact,
            "Redis 连接池上限为 32",
            MemoryTier::Hot,
        )
        .unwrap();
    let db = store
        .write_memory(
            &dup_scope,
            MemoryKind::Fact,
            "Redis 连接池最大连接数设置为 32",
            MemoryTier::Hot,
        )
        .unwrap();
    store
        .upsert_vector(&da.id, "embed::eval", &[1.0, 0.0, 0.0])
        .unwrap();
    store
        .upsert_vector(&db.id, "embed::eval", &[0.992, 0.126, 0.0])
        .unwrap();
    if store
        .consolidate_near_duplicates_zero_token("embed::eval", 10)
        .unwrap()
        == 1
        && store
            .list_records(Some(&dup_scope.as_key()), false, 10)
            .unwrap()
            .len()
            == 1
    {
        d3_pass += 1;
    }

    // Case 3.5 & 3.6: Sleep-time LLM Topic Reflection abstracts 4 fragmented facts into 1 rule + archives fragments
    let refl_scope = MemoryScope::Domain("eval-reflection".into());
    for line in [
        "`pay-core` 部署在 prod-eu 集群",
        "`pay-core` 监听 8443 TLS 端口",
        "`pay-core` 依赖 Redis Sentinel 做幂等锁",
        "`pay-core` Postgres 连接池上限设置为 64",
    ] {
        store
            .write_memory(&refl_scope, MemoryKind::Fact, line, MemoryTier::Hot)
            .unwrap();
    }
    let clusters = store.find_reflection_clusters(None, 4, 4).unwrap();
    if clusters
        .iter()
        .any(|(sc, _, m)| sc == &refl_scope.as_key() && m.len() >= 4)
    {
        d3_pass += 1;
    }
    let agents = AgentStore::new(paths.clone());
    agents.ensure_hub_bootstrapped().unwrap();
    let sessions = SessionStore::new(paths.clone());
    sessions.load_or_create_main(HUB_AGENT_ID).await.unwrap();
    let archive = ArchiveStore::from_shared(shared_db.clone()).unwrap();
    let tasks = HubTaskStore::from_shared(paths.clone(), shared_db.clone()).unwrap();
    let recorded_llm = Arc::new(Mutex::new(Vec::new()));
    let canned_reply = Arc::new(Mutex::new(
        "好的，已按 `alpha-gw` 8800 端口处理。".to_owned(),
    ));
    let mock_llm = Arc::new(MockCognitiveLlm {
        recorded: recorded_llm.clone(),
        canned_reply: canned_reply.clone(),
    });
    let runtime = Runtime::with_custom_client(
        mock_llm,
        AcpRuntime::default(),
        "mock-cog",
        agents,
        sessions,
        archive,
        store.clone(),
        tasks,
        CapabilityRegistry::new(&ws_root),
        CompactPolicy::default(),
        &ws_root,
    );
    let cons_rep = runtime.run_sleep_time_consolidation(true).await.unwrap();
    if cons_rep.reflections_created >= 1 && cons_rep.fragments_folded >= 4 {
        d3_pass += 1;
    }
    dim_scores.push(("3. Update & Sleep Reflection", d3_pass, 6));

    // =========================================================================
    // DIM 4: Temporal Window Reasoning (6 cases)
    // =========================================================================
    let mut d4_pass = 0usize;
    let t_scope = MemoryScope::Domain("eval-temporal".into());
    let t_scopes = vec![t_scope.as_key()];
    let now = Utc::now();
    let ts_today = now - ChronoDuration::minutes(30);
    let ts_yesterday = now - ChronoDuration::days(1);
    let ts_last_month = Utc.with_ymd_and_hms(2026, 11, 12, 8, 0, 0).unwrap();
    let ts_sep = Utc.with_ymd_and_hms(2026, 9, 10, 8, 0, 0).unwrap();

    let insert_dated = |content: &str, ts: chrono::DateTime<Utc>| {
        let (rec, _, _) = store
            .write_memory_with_options(
                &t_scope,
                MemoryKind::Fact,
                content,
                MemoryTier::Archive,
                MemoryWriteOptions {
                    valid_from: Some(ts),
                    ..Default::default()
                },
            )
            .unwrap();
        let db = store.shared_db();
        let conn = db.lock().unwrap();
        conn.execute(
            "UPDATE memory_records SET created_at = ?2, updated_at = ?2 WHERE id = ?1",
            params![rec.id, ts.to_rfc3339()],
        )
        .unwrap();
        rec.id
    };

    let id_today = insert_dated("流量调度方案切换为权重轮询策略", ts_today);
    let id_yest = insert_dated("流量调度方案采用最小连接数策略", ts_yesterday);
    let id_nov = insert_dated("流量调度方案采用一致性哈希策略", ts_last_month);
    let id_sep = insert_dated("流量调度方案采用随机路由策略", ts_sep);

    if store
        .recall("今天流量调度方案", Some(&t_scopes), 3)
        .unwrap()
        .first()
        .map(|r| r.id.as_str())
        == Some(id_today.as_str())
    {
        d4_pass += 1;
    }
    if store
        .recall("昨天流量调度方案", Some(&t_scopes), 3)
        .unwrap()
        .first()
        .map(|r| r.id.as_str())
        == Some(id_yest.as_str())
    {
        d4_pass += 1;
    }
    if store
        .recall("2026年11月流量调度方案", Some(&t_scopes), 3)
        .unwrap()
        .first()
        .map(|r| r.id.as_str())
        == Some(id_nov.as_str())
    {
        d4_pass += 1;
    }
    if store
        .recall("2026-09 流量调度方案", Some(&t_scopes), 3)
        .unwrap()
        .first()
        .map(|r| r.id.as_str())
        == Some(id_sep.as_str())
    {
        d4_pass += 1;
    }
    let parsed_last_week = parse_temporal_query(
        "上周部署审批流程结论",
        Utc.with_ymd_and_hms(2026, 12, 13, 12, 0, 0).unwrap(),
    );
    if parsed_last_week.has_temporal_cue
        && parsed_last_week.cleaned_query.contains("部署审批流程结论")
        && !parsed_last_week.cleaned_query.contains("上周")
    {
        d4_pass += 1;
    }
    let parsed_rel = parse_temporal_query(
        "recent incidents in last 7 days for gateway",
        Utc.with_ymd_and_hms(2026, 12, 13, 12, 0, 0).unwrap(),
    );
    if parsed_rel.has_temporal_cue && parsed_rel.after.is_some() {
        d4_pass += 1;
    }
    dim_scores.push(("4. Temporal Reasoning", d4_pass, 6));

    // =========================================================================
    // DIM 5: Coreference Expansion & User-Correction Negative Feedback Loop (6 cases)
    // =========================================================================
    let mut d5_pass = 0usize;
    let hist = vec![
        "排查 `alpha-gw` 8800 端口连接超时".to_owned(),
        "发现 `alpha-gw` 使用了旧的 8800 端口配置".to_owned(),
    ];
    if contextualize_recall_query("按上次那个方案改吧", &hist).contains("alpha-gw") {
        d5_pass += 1;
    }
    if contextualize_recall_query("fix it now", &hist).contains("alpha-gw") {
        d5_pass += 1;
    }
    if detect_user_correction_intent("不对，alpha-gw 早就改了，别再用 8800 端口")
        && !detect_user_correction_intent("请帮我查看 alpha-gw 日志")
    {
        d5_pass += 1;
    }

    // End-to-end 2-turn negative feedback loop inside Runtime!
    let stale_mem = store
        .write_memory(
            &MemoryScope::User,
            MemoryKind::Fact,
            "`alpha-gw` 历史归档监听端口 8800",
            MemoryTier::Archive,
        )
        .unwrap();
    // Turn 1: triggers `<memory-recall>` for `alpha-gw` 8800
    runtime
        .run_turn(
            TurnRequest {
                agent_id: HUB_AGENT_ID.into(),
                session_id: MAIN_SESSION_ID.into(),
                message: "`alpha-gw` 监听端口是多少".into(),
                images: Vec::new(),
                model_override: None,
            },
            None,
        )
        .await
        .unwrap();
    let after_t1 = store.get_record(&stale_mem.id).unwrap().unwrap();
    if after_t1.useful_count >= 1 {
        // Mock reply explicitly mentioned `alpha-gw` 8800 -> positive utility recorded
        d5_pass += 1;
    }
    // Turn 2: User corrects the outdated fact -> automatic negative feedback + `<memory-correction-hint>`
    runtime
        .run_turn(
            TurnRequest {
                agent_id: HUB_AGENT_ID.into(),
                session_id: MAIN_SESSION_ID.into(),
                message: "不对，alpha-gw 早就改了，8800 已经过时了，现在用 9443".into(),
                images: Vec::new(),
                model_override: None,
            },
            None,
        )
        .await
        .unwrap();
    let after_t2 = store.get_record(&stale_mem.id).unwrap().unwrap();
    if after_t2.negative_count >= 1 && after_t2.confidence < stale_mem.confidence {
        d5_pass += 1;
    }
    let last_req = recorded_llm.lock().unwrap().last().cloned().unwrap();
    if last_req.messages.iter().any(|m| {
        m.content.contains("<memory-correction-hint>") && m.content.contains(&stale_mem.id)
    }) {
        d5_pass += 1;
    }
    dim_scores.push(("5. Coref & Correction Loop", d5_pass, 6));

    // =========================================================================
    // DIM 6: Abstention, Cross-Encoder Negation Reranking & Rich Docs (6 cases)
    // =========================================================================
    let mut d6_pass = 0usize;
    // 6.1-6.2: Out-of-domain noisy queries must abstain cleanly
    for ood in [
        "quantum entanglement superconducting qubit calibration temperature",
        "南极洲企鹅迁徙路线气候变化冰川融化统计",
    ] {
        if store
            .recall_archived_hints(ood, Some(&scopes), 3)
            .unwrap()
            .is_empty()
        {
            d6_pass += 1;
        }
    }
    // 6.3-6.4: Cross-Encoder Reranker separates negation constraints cleanly
    let rerank_url = spawn_mock_rerank_server().await;
    let reranker = MemoryReranker::new(rerank_url, "qwen3-reranker-4b", None);
    let jdk_docs = vec![
        "建议升级构建镜像到 JDK 21".to_owned(),
        "铁律：禁止 JDK 21，必须锁定 JAVA_HOME 为 JDK 17 以兼容 Mockito".to_owned(),
        "前端构建使用 Node 20".to_owned(),
    ];
    let rr1 = reranker
        .rerank_with_timeout("Maven 测试用什么 JDK", &jdk_docs, 3, Duration::from_secs(2))
        .await
        .unwrap();
    let kept1 = apply_rerank_scores(jdk_docs, &rr1, 0.25, 3);
    if kept1.len() == 1 && kept1[0].contains("JDK 17") {
        d6_pass += 1;
    }
    let redis_docs = vec![
        "Redis 集群生产环境禁用 KEYS *，必须改用 SCAN 游标".to_owned(),
        "Redis 内存监控告警阈值说明".to_owned(),
    ];
    let rr2 = reranker
        .rerank_with_timeout(
            "Redis 线上遍历命令规范",
            &redis_docs,
            2,
            Duration::from_secs(2),
        )
        .await
        .unwrap();
    let kept2 = apply_rerank_scores(redis_docs, &rr2, 0.25, 2);
    if kept2.len() == 1 && kept2[0].contains("禁用 KEYS *") {
        d6_pass += 1;
    }

    // 6.5-6.6: Rich non-Markdown documents (HTML + CSV) synced directly into structured KB tree
    let rich_dir = tmp.path().join("rich-docs");
    std::fs::create_dir_all(&rich_dir).unwrap();
    std::fs::write(
        rich_dir.join("gateway-spec.html"),
        "<html><head><title>Gateway Spec</title></head><body><h1>鉴权规范</h1><p>必须携带 X-Tenant-Signature 请求头。</p></body></html>",
    )
    .unwrap();
    std::fs::write(
        rich_dir.join("gpu-inventory.csv"),
        "Host,Model,Port\nworkstation-88,Qwen3-Embedding-4B,11435\nworkstation-88,Qwen3-Reranker-4B,11436\n",
    )
    .unwrap();
    let mind = MindStore::open(data_dir.join("library-eval.db"), Embedder::local_only()).unwrap();
    mind.ensure_collection("rich-eval", "Rich Docs", "", "user", "", false)
        .unwrap();
    let sync_rep = mind.sync_directory("rich-eval", &rich_dir).await.unwrap();
    if sync_rep["added_or_updated"] == json!(2) {
        d6_pass += 1;
    }
    let csv_hits = mind
        .search_kb(&astmora_core::runtime::KnowledgeSearchRequest {
            scope: Default::default(),
            query: "Qwen3-Reranker-4B 11436".to_owned(),
            collection_id: Some("rich-eval".to_owned()),
            path_prefix: None,
            limit: 3,
        })
        .await
        .unwrap();
    if csv_hits.iter().any(|h| h.snippet.contains("11436")) {
        d6_pass += 1;
    }
    dim_scores.push(("6. Abstention, Rerank & RichKB", d6_pass, 6));

    // =========================================================================
    // Summary Scoreboard
    // =========================================================================
    let mut total_pass = 0usize;
    let mut total_cases = 0usize;
    eprintln!("\n=== Astmora Cognitive LongMemEval Scoreboard ===");
    for (name, pass, total) in &dim_scores {
        total_pass += pass;
        total_cases += total;
        eprintln!("  {name:<32} {pass}/{total}");
    }
    eprintln!(
        "  {:<32} {total_pass}/{total_cases} ({:.1}%)\n",
        "TOTAL",
        (total_pass as f64) * 100.0 / (total_cases as f64)
    );
    assert_eq!(
        total_pass, total_cases,
        "all 36 cognitive evaluation cases across 6 dimensions must pass"
    );
}
