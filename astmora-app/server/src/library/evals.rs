use serde::{Deserialize, Serialize};

use astmora_core::runtime::{
    KnowledgeSearchRequest, KnowledgeSectionRequest, MemoryScopeContext,
};

use super::{
    embedding::Embedder,
    schema::{MemoryRecallRequest, MemoryWriteRequest},
    store::MindStore,
};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct EvalGateResult {
    pub id: String,
    pub name: String,
    pub passed: bool,
    pub detail: String,
    pub latency_ms: u128,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct EvalSuiteReport {
    pub total: usize,
    pub passed: usize,
    pub all_passed: bool,
    pub gates: Vec<EvalGateResult>,
}

/// Run the 6-gate offline benchmark suite verifying every core architectural invariant
/// of `astmora-mind` (inspired by LongMemEval & LoCoMo):
/// 1. Hybrid Recall & Paraphrase Retrieval ("蓝绿发布" <-> "灰度切流")
/// 2. Bi-temporal Knowledge Update (SUPERSEDE + default active-only + include_historical timeline)
/// 3. Promotion Gate Hallucination Guard (rejects `inferred`, accepts `tool_verified`/`user_explicit`)
/// 4. Forward Loop (`Memory -> Distilled KB`, lineage + folding + lean pointer memory)
/// 5. Reverse Loop (`Imported KB V2 -> Memory Calibration`, auto-supersede inferred + conflict on pinned + authority guard)
/// 6. Lineage Cascade Invalidation & Snapshot Undo
pub async fn run_eval_suite() -> EvalSuiteReport {
    let mut gates = Vec::new();
    gates.push(gate_1_hybrid_paraphrase_recall().await);
    gates.push(gate_2_bitemporal_knowledge_update().await);
    gates.push(gate_3_promotion_gate_guard().await);
    gates.push(gate_4_forward_loop_memory_to_kb().await);
    gates.push(gate_5_reverse_loop_kb_to_memory().await);
    gates.push(gate_6_lineage_cascade_and_undo().await);

    let total = gates.len();
    let passed = gates.iter().filter(|g| g.passed).count();
    EvalSuiteReport {
        total,
        passed,
        all_passed: passed == total,
        gates,
    }
}

fn scope_ctx(agent: &str, workspace: Option<&str>) -> MemoryScopeContext {
    MemoryScopeContext {
        agent_id: agent.to_owned(),
        is_hub: false,
        workspace: workspace.map(ToOwned::to_owned),
        owned_projects: Vec::new(),
        device_id: None,
        session_id: "eval".to_owned(),
        skills: Vec::new(),
    }
}

async fn gate_1_hybrid_paraphrase_recall() -> EvalGateResult {
    let t0 = std::time::Instant::now();
    let res: Result<String, String> = async {
        let store = MindStore::open_in_memory(Embedder::local_only())?;
        store
            .write_memory_reconciled(
                &MemoryWriteRequest {
                    scope: scope_ctx("sre", Some("payments")),
                    target_scope: Some("workspace:payments".to_owned()),
                    kind: "procedural".to_owned(),
                    content: "payments 服务上线必须采用蓝绿发布方案，先验证新实例健康检查再切换 Nginx 流量。".to_owned(),
                    origin: "tool_verified".to_owned(),
                    tier: "hot".to_owned(),
                    evidence_quote: Some("蓝绿发布验证通过".to_owned()),
                    pinned: Some(true),
                },
                None,
                "eval",
                None,
            )
            .await?;

        // Paraphrase query ("灰度切流上线") with zero literal overlap on "蓝绿发布"
        let hits = store
            .recall_memories(&MemoryRecallRequest {
                scope: scope_ctx("sre", Some("payments")),
                query: "payments 灰度切流上线流程".to_owned(),
                requested_scope: None,
                include_historical: false,
                limit: 5,
            })
            .await?;
        let matched = hits.first().is_some_and(|h| h.content.contains("蓝绿发布"));
        if !matched {
            return Err(format!(
                "expected top-1 paraphrase hit, got {} hits",
                hits.len()
            ));
        }
        Ok(format!(
            "top-1 hit `{}` (score={:.3}) matched paraphrase query",
            hits[0].l0_summary, hits[0].score
        ))
    }
    .await;

    EvalGateResult {
        id: "gate_1_hybrid_paraphrase".to_owned(),
        name: "Hybrid Recall & Paraphrase Retrieval".to_owned(),
        passed: res.is_ok(),
        detail: res.unwrap_or_else(|e| e),
        latency_ms: t0.elapsed().as_millis(),
    }
}

async fn gate_2_bitemporal_knowledge_update() -> EvalGateResult {
    let t0 = std::time::Instant::now();
    let res: Result<String, String> = async {
        let store = MindStore::open_in_memory(Embedder::local_only())?;
        let first = store
            .write_memory_reconciled(
                &MemoryWriteRequest {
                    scope: scope_ctx("dev", Some("gateway")),
                    target_scope: Some("workspace:gateway".to_owned()),
                    kind: "semantic".to_owned(),
                    content: "gateway HTTP 服务监听端口为 3000。".to_owned(),
                    origin: "user_explicit".to_owned(),
                    tier: "hot".to_owned(),
                    evidence_quote: None,
                    pinned: Some(false),
                },
                None,
                "eval",
                None,
            )
            .await?;

        let second = store
            .write_memory_reconciled(
                &MemoryWriteRequest {
                    scope: scope_ctx("dev", Some("gateway")),
                    target_scope: Some("workspace:gateway".to_owned()),
                    kind: "semantic".to_owned(),
                    content: "gateway HTTP 服务监听端口已迁移为 8000。".to_owned(),
                    origin: "tool_verified".to_owned(),
                    tier: "hot".to_owned(),
                    evidence_quote: None,
                    pinned: Some(false),
                },
                None,
                "eval",
                None,
            )
            .await?;

        if second.action != "SUPERSEDE" {
            return Err(format!("expected SUPERSEDE action, got {}", second.action));
        }

        let active = store
            .recall_memories(&MemoryRecallRequest {
                scope: scope_ctx("dev", Some("gateway")),
                query: "gateway 监听端口".to_owned(),
                requested_scope: None,
                include_historical: false,
                limit: 5,
            })
            .await?;
        if active.len() != 1
            || !active[0].content.contains("8000")
            || active[0].content.contains("3000")
        {
            return Err(format!("active recall polluted: {active:?}"));
        }

        let historical = store
            .recall_memories(&MemoryRecallRequest {
                scope: scope_ctx("dev", Some("gateway")),
                query: "gateway 监听端口".to_owned(),
                requested_scope: None,
                include_historical: true,
                limit: 5,
            })
            .await?;
        let has_old = historical
            .iter()
            .any(|m| m.id == first.item_id && m.valid_to.is_some());
        if !has_old {
            return Err("historical recall missing superseded v1 record".to_owned());
        }
        Ok(format!(
            "SUPERSEDE {} -> {} verified; active-only returns 8000, historical retains 3000",
            first.item_id, second.item_id
        ))
    }
    .await;

    EvalGateResult {
        id: "gate_2_bitemporal_update".to_owned(),
        name: "Bi-Temporal Knowledge Update (SUPERSEDE)".to_owned(),
        passed: res.is_ok(),
        detail: res.unwrap_or_else(|e| e),
        latency_ms: t0.elapsed().as_millis(),
    }
}

async fn gate_3_promotion_gate_guard() -> EvalGateResult {
    let t0 = std::time::Instant::now();
    let res: Result<String, String> = async {
        let store = MindStore::open_in_memory(Embedder::local_only())?;
        let inferred = store
            .write_memory_reconciled(
                &MemoryWriteRequest {
                    scope: scope_ctx("dev", None),
                    target_scope: Some("user".to_owned()),
                    kind: "semantic".to_owned(),
                    content: "猜测 Redis 密码可能是 default123。".to_owned(),
                    origin: "inferred".to_owned(),
                    tier: "hot".to_owned(),
                    evidence_quote: None,
                    pinned: Some(false),
                },
                None,
                "eval",
                None,
            )
            .await?;

        let attempt = store
            .promote_memories_to_kb(
                "Redis 认证推测",
                std::slice::from_ref(&inferred.item_id),
                "# Redis 认证\n\n猜测密码是 default123。",
                true,
                "eval",
            )
            .await;

        match attempt {
            Ok(_) => Err("Promotion Gate FAILED to reject unverified inferred memory!".to_owned()),
            Err(msg) => Ok(format!(
                "Promotion Gate blocked unverified memory cleanly: {msg}"
            )),
        }
    }
    .await;

    EvalGateResult {
        id: "gate_3_promotion_gate".to_owned(),
        name: "Promotion Gate Hallucination Guard".to_owned(),
        passed: res.is_ok(),
        detail: res.unwrap_or_else(|e| e),
        latency_ms: t0.elapsed().as_millis(),
    }
}

async fn gate_4_forward_loop_memory_to_kb() -> EvalGateResult {
    let t0 = std::time::Instant::now();
    let res: Result<String, String> = async {
        let store = MindStore::open_in_memory(Embedder::local_only())?;
        let m1 = store
            .write_memory_reconciled(
                &MemoryWriteRequest {
                    scope: scope_ctx("dev", Some("astmora")),
                    target_scope: Some("workspace:astmora".to_owned()),
                    kind: "procedural".to_owned(),
                    content: "非交互 shell 构建 Rust 时必须先 export PATH=\"$HOME/.cargo/bin:$PATH\"。".to_owned(),
                    origin: "tool_verified".to_owned(),
                    tier: "hot".to_owned(),
                    evidence_quote: Some("cargo build --release passed".to_owned()),
                    pinned: Some(false),
                },
                None,
                "eval",
                None,
            )
            .await?;
        let m2 = store
            .write_memory_reconciled(
                &MemoryWriteRequest {
                    scope: scope_ctx("dev", Some("astmora")),
                    target_scope: Some("workspace:astmora".to_owned()),
                    kind: "procedural".to_owned(),
                    content: "构建 Tauri 桌面端必须传入 --features custom-protocol 以嵌入前端 dist 资源。".to_owned(),
                    origin: "user_explicit".to_owned(),
                    tier: "hot".to_owned(),
                    evidence_quote: Some("必须带 custom-protocol".to_owned()),
                    pinned: Some(false),
                },
                None,
                "eval",
                None,
            )
            .await?;

        let promo = store
            .promote_memories_to_kb(
                "Astmora 本地构建与发布手册",
                &[m1.item_id.clone(), m2.item_id.clone()],
                "# Astmora 本地构建与发布手册\n\n## Rust 工具链\n构建前导出 `$HOME/.cargo/bin`。\n\n## Tauri 桌面端\n使用 `--features custom-protocol` 编译发布版。\n",
                true,
                "memory-consolidator",
            )
            .await?;

        if promo.document.authority != "distilled" || promo.folded_count != 2 {
            return Err(format!("unexpected promote outcome: {promo:?}"));
        }
        let pointer = store
            .get_memory(&promo.pointer_memory_id)?
            .ok_or_else(|| "pointer memory missing".to_owned())?;
        if !pointer.content.contains(&promo.document.id) {
            return Err("pointer memory does not reference distilled doc id".to_owned());
        }
        let hits = store
            .search_kb(&KnowledgeSearchRequest {
                scope: scope_ctx("dev", Some("astmora")),
                query: "Tauri custom-protocol 构建".to_owned(),
                collection_id: None,
                path_prefix: None,
                limit: 5,
            })
            .await?;
        if hits.is_empty() || hits[0].doc_id != promo.document.id {
            return Err("distilled KB doc not retrievable via kb_search".to_owned());
        }
        Ok(format!(
            "Distilled KB `{}` created from 2 verified memories (folded=2, pointer={})",
            promo.document.id, promo.pointer_memory_id
        ))
    }
    .await;

    EvalGateResult {
        id: "gate_4_forward_loop".to_owned(),
        name: "Forward Loop (Verified Memories -> Distilled KB)".to_owned(),
        passed: res.is_ok(),
        detail: res.unwrap_or_else(|e| e),
        latency_ms: t0.elapsed().as_millis(),
    }
}

async fn gate_5_reverse_loop_kb_to_memory() -> EvalGateResult {
    let t0 = std::time::Instant::now();
    let res: Result<String, String> = async {
        let store = MindStore::open_in_memory(Embedder::local_only())?;
        store.ensure_collection("arch-docs", "架构规范文档", "权威系统设计文档", "user", "", true)?;

        let inferred_mem = store
            .write_memory_reconciled(
                &MemoryWriteRequest {
                    scope: scope_ctx("dev", None),
                    target_scope: Some("user".to_owned()),
                    kind: "semantic".to_owned(),
                    content: "billing-api 服务使用端口 7001 提供结算接口。".to_owned(),
                    origin: "inferred".to_owned(),
                    tier: "hot".to_owned(),
                    evidence_quote: None,
                    pinned: Some(false),
                },
                None,
                "eval",
                None,
            )
            .await?;
        let pinned_mem = store
            .write_memory_reconciled(
                &MemoryWriteRequest {
                    scope: scope_ctx("dev", None),
                    target_scope: Some("user".to_owned()),
                    kind: "semantic".to_owned(),
                    content: "billing-api 服务端口固定为 7002（已置顶）。".to_owned(),
                    origin: "user_explicit".to_owned(),
                    tier: "hot".to_owned(),
                    evidence_quote: None,
                    pinned: Some(true),
                },
                None,
                "eval",
                None,
            )
            .await?;

        let ingested = store
            .ingest_document(
                "arch-docs",
                "Billing API 规范 V2",
                "# Billing API 规范 V2\n\n## 网络配置\nbilling-api 生产监听端口已正式升级为 9090，旧端口全部停用。\n",
                "billing-api-spec.md",
                "imported",
                &[],
            )
            .await?;

        let inf_after = store
            .get_memory(&inferred_mem.item_id)?
            .ok_or_else(|| "inferred memory vanished".to_owned())?;
        let pin_after = store
            .get_memory(&pinned_mem.item_id)?
            .ok_or_else(|| "pinned memory vanished".to_owned())?;
        if inf_after.valid_to.is_none() {
            return Err("expected inferred memory to be auto-superseded by imported KB".to_owned());
        }
        if pin_after.valid_to.is_some() {
            return Err("pinned high-authority memory must NOT be silently superseded".to_owned());
        }
        if ingested.conflicts_opened < 1 {
            return Err("expected open conflict for pinned memory".to_owned());
        }

        // Authority Guard: `distilled` must NEVER overwrite `imported` doc at same source_path
        let guard_err = store
            .ingest_document(
                "arch-docs",
                "试图用沉淀覆盖导入",
                "# 覆盖测试\n内容",
                "billing-api-spec.md",
                "distilled",
                &[],
            )
            .await;
        if guard_err.is_ok() {
            return Err("Authority Guard FAILED: distilled overwrote imported KB doc!".to_owned());
        }

        let sec = store.read_kb_section(&KnowledgeSectionRequest {
            doc_id: ingested.document.id.clone(),
            section_id: None,
            heading_query: None,
        })?;
        if sec.memory_caveats.is_empty() {
            return Err(
                "expected pinned active memory to surface as memory_caveat on KB section".to_owned(),
            );
        }

        Ok(format!(
            "auto_superseded={}, conflicts_opened={}, caveats={}, authority_guard=ok",
            ingested.auto_superseded_memories,
            ingested.conflicts_opened,
            sec.memory_caveats.len()
        ))
    }
    .await;

    EvalGateResult {
        id: "gate_5_reverse_loop".to_owned(),
        name: "Reverse Loop (Imported KB -> Memory Calibration & Authority Guard)".to_owned(),
        passed: res.is_ok(),
        detail: res.unwrap_or_else(|e| e),
        latency_ms: t0.elapsed().as_millis(),
    }
}

async fn gate_6_lineage_cascade_and_undo() -> EvalGateResult {
    let t0 = std::time::Instant::now();
    let res: Result<String, String> = async {
        let store = MindStore::open_in_memory(Embedder::local_only())?;
        let src = store
            .write_memory_reconciled(
                &MemoryWriteRequest {
                    scope: scope_ctx("dev", None),
                    target_scope: Some("user".to_owned()),
                    kind: "semantic".to_owned(),
                    content: "PostgreSQL 每日凌晨 03:00 执行全量备份。".to_owned(),
                    origin: "tool_verified".to_owned(),
                    tier: "hot".to_owned(),
                    evidence_quote: None,
                    pinned: Some(false),
                },
                None,
                "eval",
                None,
            )
            .await?;

        let promo = store
            .promote_memories_to_kb(
                "PostgreSQL 运维手册",
                std::slice::from_ref(&src.item_id),
                "# PostgreSQL 运维手册\n\n## 备份策略\n每日凌晨 03:00 全量备份。\n",
                true,
                "eval",
            )
            .await?;

        let cascaded = store.forget_memory(&src.item_id, "eval")?;
        if cascaded < 1 {
            return Err(
                "forgetting source memory did not cascade needs_review to distilled KB doc"
                    .to_owned(),
            );
        }
        let doc = store
            .get_document(&promo.document.id)?
            .ok_or_else(|| "distilled doc missing".to_owned())?;
        if doc.status != "needs_review" {
            return Err(format!(
                "expected doc status=needs_review, got {}",
                doc.status
            ));
        }

        let snaps = store.list_snapshots(10)?;
        let forget_snap = snaps
            .iter()
            .find(|s| {
                s.op_summary.to_ascii_uppercase().contains("FORGET")
                    && s.op_summary.contains(&src.item_id)
            })
            .ok_or_else(|| "forget snapshot missing".to_owned())?;
        store.undo_snapshot(&forget_snap.id)?;
        let restored = store
            .get_memory(&src.item_id)?
            .ok_or_else(|| "restored memory missing".to_owned())?;
        if restored.valid_to.is_some() {
            return Err("undo_snapshot failed to restore valid_to=NULL".to_owned());
        }

        Ok(format!(
            "cascade_marked_review={cascaded}, snapshot `{}` undone cleanly",
            forget_snap.id
        ))
    }
    .await;

    EvalGateResult {
        id: "gate_6_lineage_and_undo".to_owned(),
        name: "Lineage Cascade Invalidation & Snapshot Undo".to_owned(),
        passed: res.is_ok(),
        detail: res.unwrap_or_else(|e| e),
        latency_ms: t0.elapsed().as_millis(),
    }
}
