use std::{path::PathBuf, sync::Arc};

use axum::{
    body::Body,
    http::{Request, StatusCode},
};
use serde_json::{json, Value};
use tempfile::tempdir;
use tower::util::ServiceExt;

use astmora_server::{
    bus::AttentionBus,
    capability::CapabilityRegistry,
    config::ConfigStore,
    devices::DeviceHub,
    domain::{
        open_shared_sqlite, AgentStore, ArchiveStore, DataPaths, HubTaskStore, NewHistoryEntry,
        SessionKind, SessionStore, HUB_AGENT_ID,
    },
    http::{router, AppState},
    llm::{AcpRuntime, ApiLlmClient, LlmHub, LlmStore, MessageRole},
    memory::MemoryStore,
    projects::ProjectStore,
    runtime::{CompactPolicy, MemoryScopeContext, PreTurnRecallRequest, Runtime},
};

async fn json_req(
    app: &axum::Router,
    method: &str,
    uri: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let mut builder = Request::builder().method(method).uri(uri);
    let req = if let Some(v) = body {
        builder = builder.header("content-type", "application/json");
        builder
            .body(Body::from(serde_json::to_vec(&v).unwrap()))
            .unwrap()
    } else {
        builder.body(Body::empty()).unwrap()
    };
    let resp = app.clone().oneshot(req).await.unwrap();
    let status = resp.status();
    let bytes = axum::body::to_bytes(resp.into_body(), 4 * 1024 * 1024)
        .await
        .unwrap();
    let val = serde_json::from_slice(&bytes)
        .unwrap_or_else(|_| json!({ "raw": String::from_utf8_lossy(&bytes) }));
    (status, val)
}

#[tokio::test]
async fn embedded_library_kb_graph_media_memory_vault_jsonl_and_reindex_e2e() {
    let tmp = tempdir().unwrap();
    let ws = tmp.path().join("workspace");
    std::fs::create_dir_all(&ws).unwrap();

    let paths = DataPaths::from_data_dir(tmp.path().join(".data"));
    let shared = open_shared_sqlite(paths.db_path()).unwrap();
    let agents = AgentStore::new(paths.clone());
    agents.ensure_hub_bootstrapped().unwrap();
    let sessions = SessionStore::new(paths.clone());
    sessions.load_or_create_main(HUB_AGENT_ID).await.unwrap();
    let archive = ArchiveStore::from_shared(shared.clone()).unwrap();
    let memory = MemoryStore::from_shared(paths.clone(), shared.clone()).unwrap();
    let tasks = HubTaskStore::from_shared(paths.clone(), shared.clone()).unwrap();
    let bus = AttentionBus::from_shared(shared.clone()).unwrap();
    let devices = DeviceHub::from_shared(shared.clone()).unwrap();
    let projects = ProjectStore::from_shared(shared.clone(), None).unwrap();
    let config = ConfigStore::from_shared(shared).unwrap();

    let temp_ai_dir = tmp.path().join("_ai");
    let demo_plugin_dir = temp_ai_dir.join("plugins").join("demo-guard");
    std::fs::create_dir_all(demo_plugin_dir.join("scripts")).unwrap();
    std::fs::create_dir_all(demo_plugin_dir.join("tests")).unwrap();
    std::fs::write(
        demo_plugin_dir.join("PLUGIN.yaml"),
        "schema_version: 2\nid: demo-guard\nname: Demo Guard\nversion: \"1.0.0\"\ncategory: data\ntags:\n  - demo\ndescription: Safe read-only SQL check plugin\ncapabilities:\n  - prompt\n  - guard\nrequired_tools:\n  - read\n",
    )
    .unwrap();
    std::fs::write(
        demo_plugin_dir.join("SKILL.md"),
        "# Demo Guard\nCheck queries before running.\n",
    )
    .unwrap();
    std::fs::write(
        demo_plugin_dir.join("scripts").join("rules.py"),
        "def is_safe_select(sql: str) -> bool:\n    return sql.strip().lower().startswith('select')\n",
    )
    .unwrap();
    std::fs::write(
        demo_plugin_dir.join("tests").join("test_rules.py"),
        "import os, sys, unittest\nsys.path.insert(0, os.path.join(os.path.dirname(__file__), '..', 'scripts'))\nfrom rules import is_safe_select\nclass TestRules(unittest.TestCase):\n    def test_select(self):\n        self.assertTrue(is_safe_select('SELECT 1'))\n",
    )
    .unwrap();

    let caps = CapabilityRegistry::new(&temp_ai_dir);
    let llm_store = LlmStore::open_in_memory().ok();
    let api_client = Arc::new(ApiLlmClient::from_env(llm_store).unwrap());

    let runtime = Runtime::with_custom_client(
        api_client.clone(),
        AcpRuntime::default(),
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

    let app = router(AppState {
        llm: LlmHub::new(api_client, AcpRuntime::default()),
        runtime: runtime.clone(),
        workspace_root: ws,
        bus,
        devices,
        projects,
        config,
    });

    // 1. Embedded Library health & native attachment to Runtime KnowledgeProvider
    let (status, health) = json_req(&app, "GET", "/api/library/health", None).await;
    assert_eq!(status, StatusCode::OK, "health failed: {health}");
    assert_eq!(health["ok"], json!(true));
    assert_eq!(health["service"], json!("astmora-library"));

    // 2. Unified Core Memory (Zero JSONL, Bidirectional Editable Markdown SSOT + Tags)
    let (s1, added) = json_req(
        &app,
        "POST",
        "/api/library/core-memory/items",
        Some(json!({
            "scope": "domain:astmora",
            "kind": "rule",
            "tier": "hot",
            "content": "all rust error paths should log structured tracing::warn fields",
            "pinned": true,
            "tags": ["rust", "logging"]
        })),
    )
    .await;
    assert_eq!(s1, StatusCode::OK, "add memory failed: {added}");
    assert_eq!(added["action"], json!("ADD"));
    assert_eq!(added["record"]["tags"], json!(["rust", "logging"]));
    assert!(
        !tmp.path().join(".data/memory-journal.jsonl").exists(),
        "memory-journal.jsonl must not exist"
    );

    let (s3, vault_list) = json_req(&app, "GET", "/api/library/core-memory/vault", None).await;
    assert_eq!(s3, StatusCode::OK);
    let files = vault_list["files"].as_array().unwrap();
    assert!(files.iter().any(|f| f["path"] == "_ai/memory/INDEX.md"));
    assert!(files
        .iter()
        .any(|f| f["path"] == "_ai/memory/projects/astmora.md"));
    assert!(tmp.path().join("workspace/vault.yaml").exists());
    assert!(tmp.path().join("workspace/.gitignore").exists());
    assert!(tmp.path().join("workspace/_templates/prd.md").exists());

    let (s4, scope_doc) = json_req(
        &app,
        "GET",
        "/api/library/core-memory/vault/_ai/memory/projects/astmora.md",
        None,
    )
    .await;
    assert_eq!(s4, StatusCode::OK);
    let orig_md = scope_doc["markdown"].as_str().unwrap().to_owned();
    assert!(orig_md.contains("tracing::warn"));
    assert!(orig_md.contains("#rust #logging"));

    // Edit memory scope Markdown directly and verify bidirectional sync + tag aggregation
    let edited_md = format!(
        "{orig_md}\n## 🔥 热记忆（Hot · 常驻上下文）\n\n- **[fact]** Windows 安装包需要先结束旧进程 #windows #release\n"
    );
    let (s4_put, saved_md) = json_req(
        &app,
        "PUT",
        "/api/library/core-memory/vault/_ai/memory/projects/astmora.md",
        Some(json!({ "markdown": edited_md })),
    )
    .await;
    assert_eq!(s4_put, StatusCode::OK, "put vault md failed: {saved_md}");
    assert_eq!(saved_md["report"]["added"], json!(1));

    // 3. Knowledge Base collection + ingest + hybrid search + in-process KnowledgeProvider pre_turn_hints
    let (s_col, col) = json_req(
        &app,
        "POST",
        "/api/library/kb/collections",
        Some(json!({
            "id": "default",
            "name": "默认资料集",
            "description": "发布与运维文档",
            "scope": "user"
        })),
    )
    .await;
    assert_eq!(s_col, StatusCode::OK, "kb collection create failed: {col}");

    let (s5, doc) = json_req(
        &app,
        "POST",
        "/api/library/kb/documents",
        Some(json!({
            "collection_id": "default",
            "title": "Astmora 发布手册",
            "source_path": "release-runbook.md",
            "authority": "imported",
            "content": "# 发布手册\n\n## 灰度验证\n\n生产服务上线前必须先通过健康检查 `/health` 再切换流量。"
        })),
    )
    .await;
    assert_eq!(s5, StatusCode::OK, "kb ingest failed: {doc}");

    let kp = runtime
        .extensions()
        .knowledge_provider()
        .expect("embedded library KnowledgeProvider must be natively attached");
    assert_eq!(kp.id(), "astmora-library");
    let hints = kp
        .pre_turn_hints(&PreTurnRecallRequest {
            scope: MemoryScopeContext::default(),
            query: "生产服务灰度验证健康检查".to_owned(),
            memory_limit: 0,
            kb_limit: 3,
        })
        .await
        .unwrap();
    assert!(
        !hints.is_empty(),
        "in-process KnowledgeProvider should return KB hints"
    );

    // 4. Vector reindex endpoint + Graph + Media Vault smoke
    let (s6, reindex) = json_req(
        &app,
        "POST",
        "/api/library/reindex-vectors",
        Some(json!({ "force": true })),
    )
    .await;
    assert_eq!(s6, StatusCode::OK, "reindex failed: {reindex}");
    assert_eq!(reindex["ok"], json!(true));
    assert!(reindex["kb_sections_reindexed"].as_u64().unwrap() >= 1);

    let (s7, graph) = json_req(&app, "GET", "/api/library/graph/overview", None).await;
    assert_eq!(s7, StatusCode::OK, "graph overview failed: {graph}");
    assert!(graph["nodes"].is_array());

    let (s8, media) = json_req(&app, "GET", "/api/library/media/vault", None).await;
    assert_eq!(s8, StatusCode::OK, "media vault failed: {media}");
    assert!(
        media.is_object(),
        "media vault should return JSON object: {media}"
    );

    // 5. One-click ingest workspace file into Library (Files -> Library bridge)
    std::fs::write(
        tmp.path().join("workspace/notes.md"),
        "# 工作区设计笔记\n\n## 核心结论\n\n文件管理与资料库通过一键收录保持轻量双向联动。\n",
    )
    .unwrap();
    let (s9, ingested) = json_req(
        &app,
        "POST",
        "/api/library/ingest-workspace-file",
        Some(json!({ "path": "notes.md" })),
    )
    .await;
    assert_eq!(
        s9,
        StatusCode::OK,
        "ingest workspace file failed: {ingested}"
    );
    assert_eq!(ingested["ok"], json!(true));
    assert_eq!(ingested["kind"], json!("document"));
    assert_eq!(ingested["document"]["title"], json!("notes"));

    // 6. Document tags, star, pin, unified tag aggregation, multi-tag AND/OR filter, version tag inheritance & delete
    let doc_id = doc["outcome"]["document"]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let (s_patch, patched) = json_req(
        &app,
        "PATCH",
        &format!("/api/library/kb/documents/{doc_id}"),
        Some(json!({
            "tags": ["#release", "Rust", "release"],
            "starred": true,
            "pinned": true
        })),
    )
    .await;
    assert_eq!(s_patch, StatusCode::OK, "patch doc meta failed: {patched}");
    assert_eq!(patched["document"]["starred"], json!(true));
    assert_eq!(patched["document"]["pinned"], json!(true));
    assert_eq!(patched["document"]["tags"], json!(["release", "Rust"]));

    // Filter with AND vs OR
    let (s_and, and_res) = json_req(
        &app,
        "GET",
        "/api/library/kb/documents?tags=release,rust&tag_mode=and&starred=true",
        None,
    )
    .await;
    assert_eq!(s_and, StatusCode::OK, "list docs AND failed: {and_res}");
    assert_eq!(and_res["documents"].as_array().unwrap().len(), 1);

    let (s_and_miss, and_miss) = json_req(
        &app,
        "GET",
        "/api/library/kb/documents?tags=release,nonexistent&tag_mode=and",
        None,
    )
    .await;
    assert_eq!(s_and_miss, StatusCode::OK);
    assert!(and_miss["documents"].as_array().unwrap().is_empty());

    let (s_or, or_res) = json_req(
        &app,
        "GET",
        "/api/library/kb/documents?tags=release,nonexistent&tag_mode=or",
        None,
    )
    .await;
    assert_eq!(s_or, StatusCode::OK);
    assert_eq!(or_res["documents"].as_array().unwrap().len(), 1);

    // Updating the same document preserves tags/starred/pinned
    let (s_v2, doc_v2) = json_req(
        &app,
        "POST",
        "/api/library/kb/documents",
        Some(json!({
            "collection_id": "default",
            "title": "Astmora 发布手册",
            "source_path": "release-runbook.md",
            "authority": "imported",
            "content": "# 发布手册 v2\n\n## 灰度验证\n\n新增标签与收藏状态在版本更新时应自动继承。"
        })),
    )
    .await;
    assert_eq!(s_v2, StatusCode::OK, "ingest v2 failed: {doc_v2}");
    assert_eq!(doc_v2["outcome"]["document"]["version"], json!(2));
    assert_eq!(doc_v2["outcome"]["document"]["starred"], json!(true));
    assert_eq!(doc_v2["outcome"]["document"]["pinned"], json!(true));
    assert_eq!(
        doc_v2["outcome"]["document"]["tags"],
        json!(["release", "Rust"])
    );

    // Unified tag directory across docs & media
    let (s_tags, tags_res) = json_req(&app, "GET", "/api/library/tags", None).await;
    assert_eq!(s_tags, StatusCode::OK, "unified tags failed: {tags_res}");
    let tag_names: Vec<&str> = tags_res["tags"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|t| t["tag"].as_str())
        .collect();
    assert!(tag_names.contains(&"release"));
    assert!(tag_names.contains(&"Rust"));

    // Media assets endpoint supports ?q=, tags=, sort=
    let (s_media_q, media_q) = json_req(
        &app,
        "GET",
        "/api/library/media/assets?q=foo&tags=bar&tag_mode=or&sort=name_asc",
        None,
    )
    .await;
    assert_eq!(
        s_media_q,
        StatusCode::OK,
        "media filtered query failed: {media_q}"
    );
    assert!(media_q["items"].is_array());

    // Delete temporary document
    let (s_tmp, tmp_doc) = json_req(
        &app,
        "POST",
        "/api/library/kb/documents",
        Some(json!({
            "collection_id": "default",
            "title": "待删除临时文档",
            "content": "# 临时文档\n\n用于验证删除流程。",
            "tags": ["temp"]
        })),
    )
    .await;
    assert_eq!(s_tmp, StatusCode::OK, "create temp doc failed: {tmp_doc}");
    let tmp_id = tmp_doc["outcome"]["document"]["id"].as_str().unwrap();
    let (s_del, del_res) = json_req(
        &app,
        "DELETE",
        &format!("/api/library/kb/documents/{tmp_id}"),
        None,
    )
    .await;
    assert_eq!(s_del, StatusCode::OK, "delete doc failed: {del_res}");
    let (s_gone, _) = json_req(
        &app,
        "GET",
        &format!("/api/library/kb/documents/{tmp_id}"),
        None,
    )
    .await;
    assert_eq!(s_gone, StatusCode::NOT_FOUND);

    // 7. Agent running sessions auto-materialized into Knowledge Base Markdown (.data/session-vault + agent-sessions)
    let large_tool_json = json!({
        "ok": true,
        "bytes": 12000,
        "content": "x".repeat(1200)
    })
    .to_string();
    let now = chrono::Utc::now();
    runtime
        .archive()
        .append_batch(&[
            NewHistoryEntry {
                agent_id: HUB_AGENT_ID,
                session_id: "chat-e2e-sync",
                session_kind: SessionKind::Main,
                role: MessageRole::User,
                content: "<memory-recall>internal</memory-recall>\n帮我排查 Redis 连接池超时原因",
                thinking: None,
                tool_calls: &[],
                tool_call_id: None,
                tool_name: None,
                tool_path: None,
                created_at: now,
            },
            NewHistoryEntry {
                agent_id: HUB_AGENT_ID,
                session_id: "chat-e2e-sync",
                session_kind: SessionKind::Main,
                role: MessageRole::Tool,
                content: &large_tool_json,
                thinking: None,
                tool_calls: &[],
                tool_call_id: Some("call_1"),
                tool_name: Some("read"),
                tool_path: Some("/workspace/redis.toml"),
                created_at: now,
            },
            NewHistoryEntry {
                agent_id: HUB_AGENT_ID,
                session_id: "chat-e2e-sync",
                session_kind: SessionKind::Main,
                role: MessageRole::Assistant,
                content: "根因已定位：Redis 连接池 max_size=4 过小，建议调大至 32 并开启 TCP keepalive。",
                thinking: None,
                tool_calls: &[],
                tool_call_id: None,
                tool_name: None,
                tool_path: None,
                created_at: now,
            },
            NewHistoryEntry {
                agent_id: HUB_AGENT_ID,
                session_id: "compact-internal-1",
                session_kind: SessionKind::Compact,
                role: MessageRole::User,
                content: "internal compaction scratchpad",
                thinking: None,
                tool_calls: &[],
                tool_call_id: None,
                tool_name: None,
                tool_path: None,
                created_at: now,
            },
        ])
        .unwrap();

    let (s_sync, sync_rep) =
        json_req(&app, "POST", "/api/library/sessions/sync", Some(json!({}))).await;
    assert_eq!(s_sync, StatusCode::OK, "sessions sync failed: {sync_rep}");
    assert_eq!(sync_rep["ok"], json!(true));
    assert_eq!(
        sync_rep["synced"],
        json!(1),
        "should sync chat-e2e-sync once: {sync_rep}"
    );
    assert_eq!(
        sync_rep["skipped"],
        json!(1),
        "should skip compact-internal-1: {sync_rep}"
    );

    let md_path = tmp
        .path()
        .join("workspace/_ai/sessions")
        .join(HUB_AGENT_ID)
        .join("chat-e2e-sync.md");
    let md_body = std::fs::read_to_string(&md_path).expect("session markdown file written");
    assert!(md_body.contains("帮我排查 Redis 连接池超时原因"));
    assert!(
        !md_body.contains("<memory-recall>"),
        "internal recall wrapper must be stripped"
    );
    assert!(
        md_body.contains("`read` `redis.toml`"),
        "compact tool trace expected"
    );
    assert!(
        !md_body.contains(&"x".repeat(500)),
        "large raw tool dump must not bloat markdown"
    );
    assert!(tmp.path().join("workspace/_ai/sessions/INDEX.md").exists());

    // Idempotent second sync reports unchanged = 1
    let (s_sync2, sync_rep2) =
        json_req(&app, "POST", "/api/library/sessions/sync", Some(json!({}))).await;
    assert_eq!(s_sync2, StatusCode::OK);
    assert_eq!(sync_rep2["unchanged"], json!(1));

    // Searchable in Knowledge Base
    let (s_kb, kb_hits) = json_req(
        &app,
        "POST",
        "/api/library/kb/search",
        Some(json!({
            "scope": { "agent_id": HUB_AGENT_ID, "owned_projects": [] },
            "collection_id": "agent-sessions",
            "query": "Redis 连接池 max_size 超时",
            "limit": 3
        })),
    )
    .await;
    assert_eq!(
        s_kb,
        StatusCode::OK,
        "kb search agent-sessions failed: {kb_hits}"
    );
    assert!(
        !kb_hits["hits"].as_array().unwrap().is_empty(),
        "synced session should be searchable in KB: {kb_hits}"
    );

    let (s_stat, stat_res) = json_req(&app, "GET", "/api/library/sessions/status", None).await;
    assert_eq!(s_stat, StatusCode::OK, "sessions status failed: {stat_res}");
    assert_eq!(stat_res["synced_docs"], json!(1));

    // 8. Multi-Dimensional Experiences (MD SSOT + Project×Skill Specificity + Hard Scope Gate + Abstention + Unified Disk Rebuild)
    let (s_e1, exp1) = json_req(
        &app,
        "POST",
        "/api/library/experiences",
        Some(json!({
            "id": "exp_astmora_release_net",
            "title": "Astmora 发布中心走公网 releases.example.com",
            "kind": "pitfall",
            "status": "verified",
            "load": "always",
            "projects": ["astmora"],
            "skills": ["astmora-releases"],
            "tags": ["发布", "网络"],
            "priority": 90,
            "body_markdown": "## 触发场景 / 症状\n执行 publish-artifact.sh 连接 10.0.0.184:16895 超时失败。\n\n## 根因\n本机无法直达内网段 10.0.0.184。\n\n## 解决做法 / 避坑要点\n发布 astmora 时必须显式传 `--server http://releases.example.com:16895`。\n"
        })),
    )
    .await;
    assert_eq!(s_e1, StatusCode::OK, "create experience 1 failed: {exp1}");
    assert!(
        tmp.path()
            .join("workspace/_ai/experiences/projects/astmora/exp_astmora_release_net.md")
            .exists(),
        "experience markdown SSOT file must be written under <workspace>/_ai/experiences/projects/<p>/"
    );

    let (s_e2, _) = json_req(
        &app,
        "POST",
        "/api/library/experiences",
        Some(json!({
            "id": "exp_generic_release_range",
            "title": "发布后验证 HTTP 206 Range 断点续传",
            "kind": "playbook",
            "status": "verified",
            "load": "always",
            "projects": [],
            "skills": ["astmora-releases"],
            "tags": ["发布"],
            "priority": 70,
            "body_markdown": "## 触发场景 / 症状\n每次上传发布包完成后验证下载可用性。\n\n## 解决做法 / 避坑要点\n执行 `curl -sI -r 0-63 <download_url>` 确认返回 HTTP 206。\n"
        })),
    )
    .await;
    assert_eq!(s_e2, StatusCode::OK);

    // Deterministic On-Skill-Load in project=astmora ranks Project×Skill cross experience #1
    let (s_r1, rec1) = json_req(
        &app,
        "POST",
        "/api/library/experiences/recall",
        Some(json!({
            "project": "astmora",
            "skills": ["astmora-releases"],
            "load_mode": "always",
            "limit": 3
        })),
    )
    .await;
    assert_eq!(
        s_r1,
        StatusCode::OK,
        "experience always recall failed: {rec1}"
    );
    let hits1 = rec1["hits"].as_array().unwrap();
    assert_eq!(hits1.len(), 2);
    assert_eq!(hits1[0]["card"]["id"], json!("exp_astmora_release_net"));
    assert_eq!(hits1[0]["specificity_label"], json!("项目×Skill 交叉"));

    // Hard Scope Gate: in another project (`moralink`), astmora-specific experience MUST NOT leak!
    let (s_r2, rec2) = json_req(
        &app,
        "POST",
        "/api/library/experiences/recall",
        Some(json!({
            "project": "moralink",
            "skills": ["astmora-releases"],
            "load_mode": "always",
            "limit": 3
        })),
    )
    .await;
    assert_eq!(s_r2, StatusCode::OK);
    let hits2 = rec2["hits"].as_array().unwrap();
    assert_eq!(hits2.len(), 1);
    assert_eq!(hits2[0]["card"]["id"], json!("exp_generic_release_range"));

    // Problem-side recall finds exact pitfall; unrelated query abstains (0 hits)
    let (s_r3, rec3) = json_req(
        &app,
        "POST",
        "/api/library/experiences/recall",
        Some(json!({
            "query": "publish-artifact.sh 10.0.0.184 超时",
            "project": "astmora",
            "skills": ["astmora-releases"],
            "limit": 3
        })),
    )
    .await;
    assert_eq!(s_r3, StatusCode::OK);
    assert_eq!(
        rec3["hits"][0]["card"]["id"],
        json!("exp_astmora_release_net")
    );

    let (s_r4, rec4) = json_req(
        &app,
        "POST",
        "/api/library/experiences/recall",
        Some(json!({
            "query": "今天中午吃什么拉面配鸡蛋",
            "project": "astmora",
            "skills": ["astmora-releases"],
            "limit": 3
        })),
    )
    .await;
    assert_eq!(s_r4, StatusCode::OK);
    assert_eq!(
        rec4["hits"].as_array().unwrap().len(),
        0,
        "unrelated query must abstain with 0 hits: {rec4}"
    );

    // Unified rebuild-from-disk rebuilds Docs + Experiences + Memories + Media cleanly from workspace/vault SSOT
    assert!(
        tmp.path()
            .join("workspace/knowledge/tech/default/release-runbook.md")
            .exists(),
        "KB doc markdown SSOT must exist under <workspace>/knowledge/tech/"
    );
    let (s_reb, reb) = json_req(
        &app,
        "POST",
        "/api/library/rebuild-from-disk",
        Some(json!({})),
    )
    .await;
    assert_eq!(s_reb, StatusCode::OK, "rebuild-from-disk failed: {reb}");
    assert!(reb["docs"]["scanned"].as_u64().unwrap() >= 1);
    assert_eq!(reb["experiences"]["indexed"], json!(2));
    assert!(reb["memory"]["scopes_synced"].as_u64().unwrap() >= 1);

    // 9. Native Experience ToolProvider (`experience_write` & `experience_recall`) + Self-Healing Maintenance API
    let tool_ids = runtime.extensions().list_tool_provider_ids();
    assert!(
        tool_ids
            .iter()
            .any(|id| id == "astmora-library-experiences"),
        "experience tool provider should be registered: {tool_ids:?}"
    );
    let hub_agent = runtime
        .agents()
        .get(HUB_AGENT_ID)
        .expect("hub agent exists");
    let extra_defs = runtime
        .extensions()
        .extra_tool_definitions(&hub_agent, SessionKind::Main);
    assert!(extra_defs.iter().any(|d| d.name == "experience_write"));
    assert!(extra_defs.iter().any(|d| d.name == "experience_recall"));

    // Invoke `experience_write` & `experience_recall` natively through Runtime ExtensionRegistry
    let tool_ctx = astmora_core::runtime::ToolContext {
        agent: hub_agent,
        session_id: "chat-e2e-sync".to_owned(),
        session_kind: SessionKind::Main,
        workspace_root: tmp.path().to_path_buf(),
        base_cwd: tmp.path().to_path_buf(),
    };
    let write_out = runtime
        .extensions()
        .execute_external_tool(
            &tool_ctx,
            "experience_write",
            &json!({
                "id": "exp_tool_written_wal",
                "title": "SQLite WAL 定期 TRUNCATE 防止体积膨胀",
                "kind": "tuning",
                "load": "auto",
                "projects": ["astmora"],
                "skills": ["sqlite-ops"],
                "tags": ["sqlite", "wal"],
                "trigger": "长期运行后 astmora-next.db-wal 持续增大。",
                "root_cause": "SQLite WAL 模式在频繁写入下未定期执行 TRUNCATE checkpoint。",
                "solution": "在自维护周期执行 `PRAGMA wal_checkpoint(TRUNCATE);` 并清理旧 LLM request_body。"
            }),
        )
        .await
        .expect("experience_write handled");
    assert!(write_out.ok, "experience_write failed: {:?}", write_out);
    assert!(
        tmp.path()
            .join("workspace/_ai/experiences/projects/astmora/exp_tool_written_wal.md")
            .exists(),
        "tool-written experience must materialize under <workspace>/_ai/experiences/projects/astmora/"
    );

    let recall_out = runtime
        .extensions()
        .execute_external_tool(
            &tool_ctx,
            "experience_recall",
            &json!({
                "query": "astmora-next.db-wal 体积膨胀",
                "project": "astmora",
                "skills": ["sqlite-ops"],
                "limit": 3
            }),
        )
        .await
        .expect("experience_recall handled");
    assert!(recall_out.ok, "experience_recall failed: {:?}", recall_out);
    assert!(
        recall_out.content.contains("exp_tool_written_wal"),
        "experience_recall should find tool-written card: {}",
        recall_out.content
    );

    // Run endurance self-healing maintenance cycle via HTTP API (flushes dirty `hits` to disk + WAL truncate)
    let (s_mrun, mrun) = json_req(
        &app,
        "POST",
        "/api/library/maintenance/run-now",
        Some(json!({ "vacuum": false })),
    )
    .await;
    assert_eq!(s_mrun, StatusCode::OK, "maintenance run-now failed: {mrun}");
    assert_eq!(mrun["ok"], json!(true));
    assert_eq!(mrun["report"]["library_wal_checkpointed"], json!(true));
    assert!(
        mrun["report"]["experience_hits_flushed"].as_u64().unwrap() >= 1,
        "dirty experience hits from recall should flush back to .md frontmatter: {mrun}"
    );
    let flushed_md = std::fs::read_to_string(
        tmp.path()
            .join("workspace/_ai/experiences/projects/astmora/exp_tool_written_wal.md"),
    )
    .unwrap();
    assert!(
        flushed_md.contains("hits: 1"),
        "hits: 1 should be persisted into YAML frontmatter: {flushed_md}"
    );

    let (s_mstat, mstat) = json_req(&app, "GET", "/api/library/maintenance/status", None).await;
    assert_eq!(
        s_mstat,
        StatusCode::OK,
        "maintenance status failed: {mstat}"
    );
    assert!(mstat["status"]["last_maintenance"].is_object());

    // 10. Canonical docs source_path zero-duplication + Media/Asset Markdown Sidecar SSOT bidirectional sync
    let (s_docs, docs_res) = json_req(
        &app,
        "GET",
        "/api/library/kb/documents?collection_id=default",
        None,
    )
    .await;
    assert_eq!(s_docs, StatusCode::OK);
    let runbook_rows: Vec<&serde_json::Value> = docs_res["documents"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|d| d["source_path"].as_str() == Some("knowledge/tech/default/release-runbook.md"))
        .collect();
    assert_eq!(
        runbook_rows.len(),
        1,
        "canonical docs source_path must never create duplicate rows: {docs_res}"
    );

    // Create a minimal valid 1x1 PNG in workspace and ingest as media asset
    let png_bytes: &[u8] = &[
        0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48, 0x44,
        0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1F,
        0x15, 0xC4, 0x89, 0x00, 0x00, 0x00, 0x0A, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9C, 0x63, 0x00,
        0x01, 0x00, 0x00, 0x05, 0x00, 0x01, 0x0D, 0x0A, 0x2D, 0xB4, 0x00, 0x00, 0x00, 0x00, 0x49,
        0x45, 0x4E, 0x44, 0xAE, 0x42, 0x60, 0x82,
    ];
    std::fs::write(tmp.path().join("workspace/diagram.png"), png_bytes).unwrap();
    let (s_mi, mi) = json_req(
        &app,
        "POST",
        "/api/library/ingest-workspace-file",
        Some(json!({ "path": "diagram.png", "library_id": "work-assets" })),
    )
    .await;
    assert_eq!(
        s_mi,
        StatusCode::OK,
        "ingest media workspace file failed: {mi}"
    );
    assert_eq!(mi["kind"], json!("media"));
    let asset_id = mi["asset"]["id"].as_str().unwrap().to_owned();
    let sidecar_path = tmp
        .path()
        .join(format!("workspace/media/_meta/{asset_id}.md"));
    assert!(
        sidecar_path.exists(),
        "media sidecar .md must be materialized under <workspace>/media/_meta/: {}",
        sidecar_path.display()
    );

    // Update metadata via API -> sidecar updates -> edit sidecar externally -> rebuild restores it
    let (s_mp, _) = json_req(
        &app,
        "PATCH",
        &format!("/api/library/media/assets/{asset_id}"),
        Some(json!({
            "title": "系统拓扑图",
            "tags": ["架构", "图示"],
            "caption": "核心模块拓扑"
        })),
    )
    .await;
    assert_eq!(s_mp, StatusCode::OK);
    let sidecar_text = std::fs::read_to_string(&sidecar_path).unwrap();
    assert!(sidecar_text.contains("系统拓扑图"));
    assert!(sidecar_text.contains("核心模块拓扑"));

    let edited_sidecar = sidecar_text.replace("系统拓扑图", "外部编辑素材标题");
    std::fs::write(&sidecar_path, edited_sidecar).unwrap();
    let (s_reb2, reb2) = json_req(
        &app,
        "POST",
        "/api/library/rebuild-from-disk",
        Some(json!({})),
    )
    .await;
    assert_eq!(
        s_reb2,
        StatusCode::OK,
        "rebuild-from-disk media failed: {reb2}"
    );
    assert!(
        reb2["media"]["metadata_restored"].as_u64().unwrap() >= 1,
        "media sidecar edit should reconcile back into SQLite: {reb2}"
    );
    let (s_mg, mg) = json_req(
        &app,
        "GET",
        &format!("/api/library/media/assets/{asset_id}"),
        None,
    )
    .await;
    assert_eq!(s_mg, StatusCode::OK);
    assert_eq!(mg["asset"]["title"], json!("外部编辑素材标题"));
}

#[tokio::test]
async fn runtime_unified_memory_experience_and_split_brain_e2e() {
    use astmora_core::{
        domain::{AgentConfig, HotSession},
        llm::{
            CompletionRequest, CompletionResponse, EventSink, LlmClient, LlmError, ResponseFormat,
        },
        memory::{MemoryKind, MemoryScope, MemoryTier, MemoryWriteOptions},
        runtime::{KnowledgeProvider, KnowledgeSectionRequest, MemoryDistillConfig, ToolContext},
    };
    use astmora_server::library::{
        agents::MindAgentTeam, EmbeddedLibraryProvider, Embedder, ExperienceService, LibraryStore,
    };
    use async_trait::async_trait;

    struct MockDistillClient;

    #[async_trait]
    impl LlmClient for MockDistillClient {
        async fn complete(
            &self,
            req: CompletionRequest,
            _events: Option<EventSink>,
            _cancel: Option<&mut tokio::sync::watch::Receiver<bool>>,
        ) -> Result<CompletionResponse, LlmError> {
            Ok(CompletionResponse {
                id: "mock_1".to_owned(),
                model: req.model,
                provider_id: "mock".to_owned(),
                content: r#"{"operations":[{"action":"add","scope":"user","kind":"fact","tier":"hot","content":"用户规定基准网关端口统一使用 9443","confidence":0.96}]}"#.to_owned(),
                thinking: String::new(),
                tool_calls: Vec::new(),
                usage: None,
                cache_creation_tokens: None,
                responses_output: Vec::new(),
            })
        }

        async fn complete_with_response_format(
            &self,
            req: CompletionRequest,
            _response_format: Option<ResponseFormat>,
            events: Option<EventSink>,
            cancel: Option<&mut tokio::sync::watch::Receiver<bool>>,
        ) -> Result<CompletionResponse, LlmError> {
            self.complete(req, events, cancel).await
        }
    }

    let tmp = tempdir().unwrap();
    let ws = tmp.path().join("alpha-proj");
    std::fs::create_dir_all(&ws).unwrap();

    let paths = DataPaths::from_data_dir(tmp.path().join(".data"));
    let shared = open_shared_sqlite(paths.db_path()).unwrap();
    let agents = AgentStore::new(paths.clone());
    agents.ensure_hub_bootstrapped().unwrap();

    let mut specialist = AgentConfig::default_hub();
    specialist.id = "specialist-alpha".to_owned();
    specialist.name = "Alpha Specialist".to_owned();
    specialist.is_hub = false;
    specialist.workspace = Some(ws.display().to_string());
    specialist.owned_projects = Vec::new();
    specialist.device_id = Some("dev-win-1".to_owned());
    specialist.plugins = vec!["cargo".to_owned()];
    specialist.extra_skills = vec!["rust-build".to_owned()];
    agents.save(&specialist).unwrap();

    let sessions = SessionStore::new(paths.clone());
    sessions.load_or_create_main(HUB_AGENT_ID).await.unwrap();
    let archive = ArchiveStore::from_shared(shared.clone()).unwrap();
    let memory = MemoryStore::from_shared(paths.clone(), shared.clone()).unwrap();
    let tasks = HubTaskStore::from_shared(paths.clone(), shared.clone()).unwrap();
    let bus = AttentionBus::from_shared(shared.clone()).unwrap();
    let devices = DeviceHub::from_shared(shared.clone()).unwrap();
    let projects = ProjectStore::from_shared(shared.clone(), None).unwrap();
    let config = ConfigStore::from_shared(shared).unwrap();

    let temp_ai_dir = tmp.path().join("_ai");
    let demo_plugin_dir = temp_ai_dir.join("plugins").join("demo-guard");
    std::fs::create_dir_all(demo_plugin_dir.join("scripts")).unwrap();
    std::fs::create_dir_all(demo_plugin_dir.join("tests")).unwrap();
    std::fs::write(
        demo_plugin_dir.join("PLUGIN.yaml"),
        "schema_version: 2\nid: demo-guard\nname: Demo Guard\nversion: \"1.0.0\"\ncategory: data\ntags:\n  - demo\ndescription: Safe read-only SQL check plugin\ncapabilities:\n  - prompt\n  - guard\nrequired_tools:\n  - read\n",
    )
    .unwrap();
    std::fs::write(
        demo_plugin_dir.join("SKILL.md"),
        "# Demo Guard\nCheck queries before running.\n",
    )
    .unwrap();
    std::fs::write(
        demo_plugin_dir.join("scripts").join("rules.py"),
        "def is_safe_select(sql: str) -> bool:\n    return sql.strip().lower().startswith('select')\n",
    )
    .unwrap();
    std::fs::write(
        demo_plugin_dir.join("tests").join("test_rules.py"),
        "import os, sys, unittest\nsys.path.insert(0, os.path.join(os.path.dirname(__file__), '..', 'scripts'))\nfrom rules import is_safe_select\nclass TestRules(unittest.TestCase):\n    def test_select(self):\n        self.assertTrue(is_safe_select('SELECT 1'))\n",
    )
    .unwrap();

    let caps = CapabilityRegistry::new(&temp_ai_dir);
    let llm_store = LlmStore::open_in_memory().ok();
    let api_client = Arc::new(ApiLlmClient::from_env(llm_store).unwrap());

    let runtime = Runtime::with_custom_client(
        Arc::new(MockDistillClient),
        AcpRuntime::default(),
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

    let app = router(AppState {
        llm: LlmHub::new(api_client, AcpRuntime::default()),
        runtime: runtime.clone(),
        workspace_root: ws.clone(),
        bus,
        devices,
        projects,
        config,
    });

    // 1. Seed Core Memory (pinned rule) + KB Doc + Experience Cards (via tool dedup + API)
    let core_rec = memory
        .write_memory_with_options(
            &MemoryScope::Domain("alpha-proj".into()),
            MemoryKind::Rule,
            "alpha-proj uses tokio port 7443 on dev-win-1",
            MemoryTier::Hot,
            MemoryWriteOptions {
                pinned: Some(true),
                origin: Some("manual".into()),
                tags: Some(vec!["alpha".into(), "tokio".into()]),
                ..Default::default()
            },
        )
        .unwrap()
        .0;

    let (s_doc, doc_res) = json_req(
        &app,
        "POST",
        "/api/library/kb/documents",
        Some(json!({
            "collection_id": "default",
            "title": "Alpha Deployment Guide",
            "source_path": "alpha-deploy.md",
            "authority": "imported",
            "content": "# Alpha Deployment\n\n## Port Configuration\n\nAlways bind cargo build runner to port 7443 and pass `--locked`."
        })),
    )
    .await;
    assert_eq!(s_doc, StatusCode::OK, "kb ingest failed: {doc_res}");

    // Device-bound pitfall tied to `cargo` skill & `alpha-proj`
    let (s_e1, exp1) = json_req(
        &app,
        "POST",
        "/api/library/experiences",
        Some(json!({
            "id": "exp_alpha_cargo_lock",
            "title": "Cargo build locked fails without registry sync",
            "kind": "pitfall",
            "status": "verified",
            "load": "auto",
            "projects": ["alpha-proj"],
            "skills": ["cargo"],
            "devices": ["dev-win-1"],
            "tags": ["cargo", "locked"],
            "priority": 90,
            "body_markdown": "## 触发场景 / 症状\n执行 cargo build --locked 报 lockfile mismatch。\n\n## 解决做法 / 避坑要点\n先执行 cargo generate-lockfile 后再编包。"
        })),
    )
    .await;
    assert_eq!(s_e1, StatusCode::OK, "create exp failed: {exp1}");

    let (s_e2, exp2) = json_req(
        &app,
        "POST",
        "/api/library/experiences",
        Some(json!({
            "id": "exp_alpha_port_bind",
            "title": "Tokio bind EADDRINUSE on port 7443",
            "kind": "debug",
            "status": "verified",
            "load": "auto",
            "projects": ["alpha-proj"],
            "skills": ["rust-build"],
            "devices": ["dev-win-1"],
            "tags": ["port", "7443"],
            "priority": 85,
            "body_markdown": "## 触发场景 / 症状\ncargo build runner startup failed on port 7443。\n\n## 解决做法 / 避坑要点\n先 kill 旧进程后再启动 7443 端口监听。"
        })),
    )
    .await;
    assert_eq!(s_e2, StatusCode::OK, "create exp2 failed: {exp2}");

    // 2. Verify pre_turn_hints: workspace-basename fallback + device_id + balanced slots + `kb_read_section("exp_*")`
    let kp = runtime
        .extensions()
        .knowledge_provider()
        .expect("knowledge provider attached");
    let hints = kp
        .pre_turn_hints(&PreTurnRecallRequest {
            scope: MemoryScopeContext {
                agent_id: specialist.id.clone(),
                is_hub: false,
                workspace: Some(ws.display().to_string()),
                owned_projects: Vec::new(),
                device_id: Some("dev-win-1".to_owned()),
                session_id: "chat-test".to_owned(),
                skills: vec!["cargo".to_owned(), "rust-build".to_owned()],
            },
            query: "cargo build locked port 7443".to_owned(),
            memory_limit: 0,
            kb_limit: 3,
        })
        .await
        .unwrap();
    assert!(
        hints.iter().any(|h| h.doc_id.starts_with("exp_alpha_")),
        "workspace fallback + device_id must surface alpha experience card: {hints:?}"
    );
    assert!(
        hints.iter().any(|h| !h.doc_id.starts_with("exp_")),
        "balanced slot reservation must preserve >=1 KB doc alongside experiences: {hints:?}"
    );

    let sec = kp
        .read_section(&KnowledgeSectionRequest {
            doc_id: "exp_alpha_cargo_lock".to_owned(),
            section_id: None,
            heading_query: None,
        })
        .await
        .expect("kb_read_section must resolve exp_* pointers cleanly without 404");
    assert!(sec.content.contains("cargo generate-lockfile"));

    // 3. Verify Channel 4 (On-Tool-Error) surfaces domain-skill (`cargo`) card even when failing tool is `exec`
    let tool_ctx = ToolContext {
        agent: specialist.clone(),
        session_id: "chat-err".to_owned(),
        session_kind: SessionKind::Main,
        base_cwd: ws.clone(),
        workspace_root: ws.clone(),
    };
    let hook_out = runtime
        .extensions()
        .run_after_tool_hooks(
            &tool_ctx,
            "exec",
            &json!({ "command": "cargo build --locked" }),
            astmora_core::runtime::ToolExecutionOutput::err(
                "error: lockfile mismatch on cargo build --locked",
            ),
        )
        .await;
    assert!(
        hook_out.content.contains("exp_alpha_cargo_lock")
            || hook_out
                .content
                .contains("Cargo build locked fails without registry sync"),
        "Channel 4 must surface project×skill card on exec tool error: {}",
        hook_out.content
    );

    // Also verify Main session exposes experience_write / experience_recall
    let main_defs = runtime
        .extensions()
        .extra_tool_definitions(&specialist, SessionKind::Main);
    assert!(main_defs.iter().any(|d| d.name == "experience_write"));
    assert!(main_defs.iter().any(|d| d.name == "experience_recall"));

    // 4. Verify experience_write pre-write deduplication by title + overlapping project
    let dup_w1 = runtime
        .extensions()
        .execute_external_tool(
            &tool_ctx,
            "experience_write",
            &json!({
                "title": "Deduped Build Cache Pitfall",
                "trigger": "Incremental sccache stale obj",
                "solution": "Run cargo clean -p target-crate",
                "tags": ["sccache"]
            }),
        )
        .await
        .unwrap();
    assert!(dup_w1.ok, "first experience_write failed: {:?}", dup_w1);
    let w1_json: Value = serde_json::from_str(&dup_w1.content).unwrap();
    let first_id = w1_json["id"].as_str().unwrap().to_owned();

    let dup_w2 = runtime
        .extensions()
        .execute_external_tool(
            &tool_ctx,
            "experience_write",
            &json!({
                "title": "deduped build cache pitfall",
                "trigger": "Incremental sccache stale obj v2",
                "solution": "Run cargo clean -p target-crate && cargo check",
                "tags": ["cache"]
            }),
        )
        .await
        .unwrap();
    assert!(dup_w2.ok);
    let w2_json: Value = serde_json::from_str(&dup_w2.content).unwrap();
    assert_eq!(
        w2_json["id"],
        json!(first_id),
        "duplicate title must reuse ID"
    );
    assert_eq!(w2_json["deduped"], json!(true));

    // 5. Verify disk deletion + rebuild clears mirrored KB document (zero orphans)
    std::fs::remove_file(
        tmp.path()
            .join("alpha-proj/_ai/experiences/projects/alpha-proj/exp_alpha_port_bind.md"),
    )
    .unwrap();
    let (s_reb, reb) = json_req(
        &app,
        "POST",
        "/api/library/rebuild-from-disk",
        Some(json!({})),
    )
    .await;
    assert_eq!(s_reb, StatusCode::OK, "rebuild failed: {reb}");
    let (s_exp_docs, exp_docs) = json_req(
        &app,
        "GET",
        "/api/library/kb/documents?collection_id=experiences",
        None,
    )
    .await;
    assert_eq!(s_exp_docs, StatusCode::OK);
    let docs_arr = exp_docs["documents"].as_array().unwrap();
    assert!(
        !docs_arr.iter().any(|d| d["source_path"]
            .as_str()
            .is_some_and(|p| p.contains("exp_alpha_port_bind"))),
        "deleted experience markdown must not leave orphaned KB document: {exp_docs}"
    );

    // 6. Verify Graph Overview includes real Core Memory (`mem_*`) + Experience (`exp_*`) nodes
    let (s_graph, graph) = json_req(&app, "GET", "/api/library/graph/overview", None).await;
    assert_eq!(s_graph, StatusCode::OK, "graph failed: {graph}");
    let gnodes = graph["nodes"].as_array().unwrap();
    assert!(
        gnodes.iter().any(|n| n["id"] == json!(core_rec.id)),
        "graph overview must include Core Memory node {}: {graph}",
        core_rec.id
    );
    assert!(
        gnodes
            .iter()
            .any(|n| n["id"] == json!("exp_alpha_cargo_lock") && n["layer"] == json!("experience")),
        "graph overview must include Experience node on layer=experience: {graph}"
    );

    // 7. Verify POST /api/library/reindex-vectors reports experiences_reindexed & core_memories_reindexed
    let (s_reidx, reidx) = json_req(
        &app,
        "POST",
        "/api/library/reindex-vectors",
        Some(json!({ "force": true })),
    )
    .await;
    assert_eq!(s_reidx, StatusCode::OK, "reindex failed: {reidx}");
    assert!(
        reidx["experiences_reindexed"].as_u64().unwrap() >= 1,
        "reindex-vectors must report experiences_reindexed >= 1: {reidx}"
    );
    assert!(reidx["core_memories_reindexed"].is_u64());

    // 8. Verify POST /api/library/chat (offline deterministic) cites Core Memory + Experience Card
    let (s_chat, chat) = json_req(
        &app,
        "POST",
        "/api/library/chat",
        Some(json!({
            "messages": [{ "role": "user", "content": "alpha-proj 7443 cargo build locked" }],
            "scope": {
                "agent_id": HUB_AGENT_ID,
                "owned_projects": ["alpha-proj"],
                "device_id": "dev-win-1",
                "skills": ["cargo"]
            },
            "use_llm": false,
            "save_episode": false
        })),
    )
    .await;
    assert_eq!(s_chat, StatusCode::OK, "chat failed: {chat}");
    let cites = chat["citations"].as_array().unwrap();
    assert!(
        cites.iter().any(|c| c["id"] == json!(core_rec.id)),
        "Library chat must cite Core Memory: {chat}"
    );
    assert!(
        cites
            .iter()
            .any(|c| c["id"] == json!("exp_alpha_cargo_lock") && c["kind"] == json!("experience")),
        "Library chat must cite Experience card: {chat}"
    );

    // 9. Verify idle distillation sweep detects idle `chat-*` SessionKind::Main sessions
    let base_ts = chrono::Utc::now() - chrono::Duration::seconds(1_200);
    runtime.set_memory_distill_config(MemoryDistillConfig::default());
    let mut idle_chat = HotSession::new_main(HUB_AGENT_ID);
    idle_chat.id = "chat-idle-sweep".to_owned();
    idle_chat.updated_at = base_ts;
    sessions.create(&idle_chat).await.unwrap();
    archive
        .append_batch(&[
            NewHistoryEntry {
                agent_id: HUB_AGENT_ID,
                session_id: "chat-idle-sweep",
                session_kind: SessionKind::Main,
                role: MessageRole::User,
                content: "记住以后基准网关端口统一使用 9443",
                thinking: None,
                tool_calls: &[],
                tool_call_id: None,
                tool_name: None,
                tool_path: None,
                created_at: base_ts,
            },
            NewHistoryEntry {
                agent_id: HUB_AGENT_ID,
                session_id: "chat-idle-sweep",
                session_kind: SessionKind::Main,
                role: MessageRole::Assistant,
                content: "好的，已记住基准网关端口为 9443。",
                thinking: None,
                tool_calls: &[],
                tool_call_id: None,
                tool_name: None,
                tool_path: None,
                created_at: base_ts,
            },
            NewHistoryEntry {
                agent_id: HUB_AGENT_ID,
                session_id: "chat-idle-sweep",
                session_kind: SessionKind::Main,
                role: MessageRole::User,
                content: "再确认一次，新服务配置也按 9443 走",
                thinking: None,
                tool_calls: &[],
                tool_call_id: None,
                tool_name: None,
                tool_path: None,
                created_at: base_ts,
            },
            NewHistoryEntry {
                agent_id: HUB_AGENT_ID,
                session_id: "chat-idle-sweep",
                session_kind: SessionKind::Main,
                role: MessageRole::Assistant,
                content: "已确认。",
                thinking: None,
                tool_calls: &[],
                tool_call_id: None,
                tool_name: None,
                tool_path: None,
                created_at: base_ts,
            },
        ])
        .unwrap();
    let executed = runtime
        .run_idle_memory_distillation_sweep(chrono::Utc::now() + chrono::Duration::seconds(600))
        .await
        .unwrap();
    assert!(
        executed >= 1,
        "idle distillation sweep must pick up idle chat-* Main session"
    );
    let distilled_hits = memory.recall("9443", None, 5).unwrap();
    assert!(
        distilled_hits.iter().any(|r| r.content.contains("9443")),
        "distilled fact from chat-* session must persist into Core Memory"
    );

    // 10. Stalled remote embedder fail-open test: 2s blackhole must still return FTS5 pre_turn_hints < 250ms
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let stalled_addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        while let Ok((socket, _)) = listener.accept().await {
            tokio::spawn(async move {
                tokio::time::sleep(std::time::Duration::from_millis(2_000)).await;
                drop(socket);
            });
        }
    });
    let stalled_tmp = tempdir().unwrap();
    let stalled_embedder =
        Embedder::with_endpoint(format!("http://{stalled_addr}/v1"), "stalled-model", None);
    let stalled_store =
        LibraryStore::open(stalled_tmp.path().join("library.db"), stalled_embedder).unwrap();
    let _ = stalled_store.ensure_collection(
        "default",
        "默认",
        "test",
        "user",
        &stalled_tmp.path().display().to_string(),
        false,
    );
    let stalled_exps =
        ExperienceService::new(stalled_store.clone(), stalled_tmp.path(), ws.clone()).unwrap();
    // Upsert directly while bypassing 6s remote wait? Wait: upsert uses embed(), which waits 6s on accept;
    // write markdown directly and sync/index or use a local-seeded DB reopened with stalled embedder!
    drop(stalled_exps);
    drop(stalled_store);

    let fast_store = LibraryStore::open(
        stalled_tmp.path().join("library.db"),
        Embedder::local_only(),
    )
    .unwrap();
    let fast_exps =
        ExperienceService::new(fast_store.clone(), stalled_tmp.path(), ws.clone()).unwrap();
    fast_exps
        .upsert(astmora_server::library::experiences::UpsertExperienceReq {
            id: Some("exp_stalled_fts_probe".to_owned()),
            title: "Stalled Embedder ZQBX9 Recovery Guide".to_owned(),
            kind: Some("pitfall".to_owned()),
            status: Some("verified".to_owned()),
            load: Some("auto".to_owned()),
            projects: vec!["alpha-proj".to_owned()],
            skills: Vec::new(),
            agents: Vec::new(),
            devices: Vec::new(),
            tags: vec!["zqbx9".to_owned()],
            priority: Some(90),
            source_session: None,
            body_markdown: "## 触发场景 / 症状\nZQBX9 timeout during build\n\n## 解决做法 / 避坑要点\nUse `--offline-fallback-zqbx9` flag."
                .to_owned(),
        })
        .await
        .unwrap();
    drop(fast_exps);
    drop(fast_store);

    let stalled_store2 = LibraryStore::open(
        stalled_tmp.path().join("library.db"),
        Embedder::with_endpoint(format!("http://{stalled_addr}/v1"), "stalled-model", None),
    )
    .unwrap();
    let stalled_exps2 =
        ExperienceService::new(stalled_store2.clone(), stalled_tmp.path(), ws.clone()).unwrap();
    let stalled_team = Arc::new(
        MindAgentTeam::with_client(
            stalled_store2.clone(),
            &stalled_tmp.path().join("studio"),
            Arc::new(MockDistillClient),
            "mock",
            false,
        )
        .unwrap(),
    );
    let stalled_provider =
        EmbeddedLibraryProvider::new(stalled_store2, stalled_team, stalled_exps2);
    let t0 = std::time::Instant::now();
    let stalled_hits = stalled_provider
        .pre_turn_hints(&PreTurnRecallRequest {
            scope: MemoryScopeContext {
                agent_id: specialist.id.clone(),
                is_hub: false,
                workspace: Some(ws.display().to_string()),
                owned_projects: Vec::new(),
                device_id: None,
                session_id: "stalled".to_owned(),
                skills: Vec::new(),
            },
            query: "ZQBX9 timeout".to_owned(),
            memory_limit: 0,
            kb_limit: 2,
        })
        .await
        .unwrap();
    let elapsed = t0.elapsed();
    assert!(
        elapsed < std::time::Duration::from_millis(300),
        "stalled embedder pre_turn_hints must fail open <300ms, got {:?}",
        elapsed
    );
    assert!(
        stalled_hits
            .iter()
            .any(|h| h.doc_id == "exp_stalled_fts_probe"),
        "FTS5 fallback must still hit during stalled remote embedder: {stalled_hits:?}"
    );
}

#[tokio::test]
async fn self_evolving_experience_memory_bridge_and_fork_recall_e2e() {
    use astmora_core::{
        domain::{AgentConfig, HotSession},
        llm::{
            CompletionRequest, CompletionResponse, EventSink, LlmClient, LlmError, ResponseFormat,
        },
        runtime::{ToolContext, TurnRequest},
    };
    use astmora_server::library::{Embedder, ExperienceService, LibraryStore};
    use async_trait::async_trait;
    use std::sync::Mutex as StdMutex;

    #[derive(Default)]
    struct CapturingForkLlm {
        seen_prompts: StdMutex<Vec<String>>,
    }

    #[async_trait]
    impl LlmClient for CapturingForkLlm {
        async fn complete(
            &self,
            req: CompletionRequest,
            _events: Option<EventSink>,
            _cancel: Option<&mut tokio::sync::watch::Receiver<bool>>,
        ) -> Result<CompletionResponse, LlmError> {
            let joined = req
                .messages
                .iter()
                .map(|m| m.content.as_str())
                .collect::<Vec<_>>()
                .join("\n");
            self.seen_prompts.lock().unwrap().push(joined);
            Ok(CompletionResponse {
                id: "fork_cap_1".to_owned(),
                model: req.model,
                provider_id: "mock".to_owned(),
                content: "verified fork reply".to_owned(),
                thinking: String::new(),
                tool_calls: Vec::new(),
                usage: None,
                cache_creation_tokens: None,
                responses_output: Vec::new(),
            })
        }

        async fn complete_with_response_format(
            &self,
            req: CompletionRequest,
            _response_format: Option<ResponseFormat>,
            events: Option<EventSink>,
            cancel: Option<&mut tokio::sync::watch::Receiver<bool>>,
        ) -> Result<CompletionResponse, LlmError> {
            self.complete(req, events, cancel).await
        }
    }

    let tmp = tempdir().unwrap();
    let ws = tmp.path().join("alpha-proj");
    std::fs::create_dir_all(&ws).unwrap();

    let paths = DataPaths::from_data_dir(tmp.path().join(".data"));
    let shared = open_shared_sqlite(paths.db_path()).unwrap();
    let agents = AgentStore::new(paths.clone());
    agents.ensure_hub_bootstrapped().unwrap();

    let mut specialist = AgentConfig::default_hub();
    specialist.id = "specialist-evolve".to_owned();
    specialist.name = "Evolve Specialist".to_owned();
    specialist.is_hub = false;
    specialist.workspace = Some(ws.display().to_string());
    specialist.owned_projects = vec!["alpha-proj".to_owned()];
    specialist.plugins = vec!["cargo".to_owned()];
    specialist.extra_skills = Vec::new();
    agents.save(&specialist).unwrap();

    let sessions = SessionStore::new(paths.clone());
    sessions.load_or_create_main(HUB_AGENT_ID).await.unwrap();
    let mut fork_sess = HotSession::new_main(&specialist.id);
    fork_sess.id = "fork-recall-1".to_owned();
    fork_sess.kind = SessionKind::Fork;
    fork_sess.parent_session_id = Some("main".to_owned());
    sessions.create(&fork_sess).await.unwrap();

    let archive = ArchiveStore::from_shared(shared.clone()).unwrap();
    let memory = MemoryStore::from_shared(paths.clone(), shared.clone()).unwrap();
    let tasks = HubTaskStore::from_shared(paths.clone(), shared.clone()).unwrap();
    let bus = AttentionBus::from_shared(shared.clone()).unwrap();
    let devices = DeviceHub::from_shared(shared.clone()).unwrap();
    let projects = ProjectStore::from_shared(shared.clone(), None).unwrap();
    let config = ConfigStore::from_shared(shared).unwrap();

    let temp_ai_dir = tmp.path().join("_ai");
    let demo_plugin_dir = temp_ai_dir.join("plugins").join("demo-guard");
    std::fs::create_dir_all(demo_plugin_dir.join("scripts")).unwrap();
    std::fs::create_dir_all(demo_plugin_dir.join("tests")).unwrap();
    std::fs::write(
        demo_plugin_dir.join("PLUGIN.yaml"),
        "schema_version: 2\nid: demo-guard\nname: Demo Guard\nversion: \"1.0.0\"\ncategory: data\ntags:\n  - demo\ndescription: Safe read-only SQL check plugin\ncapabilities:\n  - prompt\n  - guard\nrequired_tools:\n  - read\n",
    )
    .unwrap();
    std::fs::write(
        demo_plugin_dir.join("SKILL.md"),
        "# Demo Guard\nCheck queries before running.\n",
    )
    .unwrap();
    std::fs::write(
        demo_plugin_dir.join("scripts").join("rules.py"),
        "def is_safe_select(sql: str) -> bool:\n    return sql.strip().lower().startswith('select')\n",
    )
    .unwrap();
    std::fs::write(
        demo_plugin_dir.join("tests").join("test_rules.py"),
        "import os, sys, unittest\nsys.path.insert(0, os.path.join(os.path.dirname(__file__), '..', 'scripts'))\nfrom rules import is_safe_select\nclass TestRules(unittest.TestCase):\n    def test_select(self):\n        self.assertTrue(is_safe_select('SELECT 1'))\n",
    )
    .unwrap();

    let caps = CapabilityRegistry::new(&temp_ai_dir);
    let llm_store = LlmStore::open_in_memory().ok();
    let api_client = Arc::new(ApiLlmClient::from_env(llm_store).unwrap());
    let capturing_llm = Arc::new(CapturingForkLlm::default());

    let runtime = Runtime::with_custom_client(
        capturing_llm.clone(),
        AcpRuntime::default(),
        "mock",
        agents,
        sessions,
        archive.clone(),
        memory,
        tasks,
        caps,
        CompactPolicy::default(),
        &ws,
    );
    let app = router(AppState {
        llm: LlmHub::new(api_client, AcpRuntime::default()),
        runtime: runtime.clone(),
        workspace_root: ws.clone(),
        bus,
        devices,
        projects,
        config,
    });

    // 1. Triad v5.1 Fixed Governance Windows (`review` / `guardian` / `builder`) + Role Lesson Cap + Experience Metabolism
    let lib_store =
        LibraryStore::open(paths.data_dir().join("library.db"), Embedder::local_only()).unwrap();
    let exps = ExperienceService::new(lib_store, paths.data_dir(), ws.clone()).unwrap();

    // 1a. Lazy triad overview & lazy creation of all 3 governance sessions (`review` / `guardian` / `builder`)
    let (sc_ov, ov_before) = json_req(
        &app,
        "GET",
        &format!("/api/agent/{}/review", specialist.id),
        None,
    )
    .await;
    assert_eq!(sc_ov, StatusCode::OK, "review overview failed: {ov_before}");
    assert_eq!(ov_before["enabled"], json!(true));
    assert_eq!(ov_before["baton"]["active"], json!(false));
    assert_eq!(ov_before["max_lessons_per_role"], json!(5));

    for sid in ["review", "guardian", "builder"] {
        let (sc_sess, sess_json) = json_req(
            &app,
            "GET",
            &format!("/api/agent/{}/sessions/{sid}", specialist.id),
            None,
        )
        .await;
        assert_eq!(
            sc_sess,
            StatusCode::OK,
            "lazy {sid} session failed: {sess_json}"
        );
        assert_eq!(sess_json["session"]["id"], json!(sid));
        assert_eq!(sess_json["session"]["kind"], json!("review"));
    }

    // 1b. Triad tools are strictly role-scoped per fixed session and NEVER leak into Main
    let main_tools = runtime.extensions().extra_tool_definitions_for_session(
        &specialist,
        SessionKind::Main,
        "main",
    );
    assert!(
        !main_tools
            .iter()
            .any(|t| t.name.starts_with("triad_") || t.name == "update_role_lesson"),
        "triad tools must never leak into Main sessions"
    );
    let rev_tools = runtime.extensions().extra_tool_definitions_for_session(
        &specialist,
        SessionKind::Review,
        "review",
    );
    for expected in [
        "triad_git_inspect",
        "triad_propose",
        "triad_verify_submit",
        "update_role_lesson",
    ] {
        assert!(
            rev_tools.iter().any(|t| t.name == expected),
            "missing reviewer tool {expected}"
        );
    }
    assert!(!rev_tools
        .iter()
        .any(|t| t.name == "triad_guard_vote" || t.name == "triad_worktree_patch"));

    let guard_tools = runtime.extensions().extra_tool_definitions_for_session(
        &specialist,
        SessionKind::Review,
        "guardian",
    );
    for expected in [
        "triad_git_inspect",
        "triad_guard_vote",
        "update_role_lesson",
    ] {
        assert!(
            guard_tools.iter().any(|t| t.name == expected),
            "missing guardian tool {expected}"
        );
    }
    assert!(!guard_tools
        .iter()
        .any(|t| t.name == "triad_propose" || t.name == "triad_build_submit"));

    let build_tools = runtime.extensions().extra_tool_definitions_for_session(
        &specialist,
        SessionKind::Review,
        "builder",
    );
    for expected in [
        "triad_git_inspect",
        "triad_worktree_prepare",
        "triad_worktree_patch",
        "triad_worktree_test",
        "triad_build_submit",
        "triad_build_reject_upstream",
        "update_role_lesson",
    ] {
        assert!(
            build_tools.iter().any(|t| t.name == expected),
            "missing builder tool {expected}"
        );
    }

    // 1c. Role Lesson anti-bloat cap (<= 5 rules; 6th `add` rejected; `replace` & `merge` succeed; rollback works)
    let ctx_reviewer = ToolContext {
        agent: specialist.clone(),
        session_id: "review".to_owned(),
        session_kind: SessionKind::Review,
        base_cwd: ws.clone(),
        workspace_root: ws.clone(),
    };
    let mut rule_ids = Vec::new();
    for idx in 1..=5 {
        let out = runtime
            .extensions()
            .execute_external_tool(
                &ctx_reviewer,
                "update_role_lesson",
                &json!({
                    "op": "add",
                    "text": format!("审校原则 #{idx}：所有提案必须附源码行号与单测验证。"),
                    "reason": format!("calibration #{idx}")
                }),
            )
            .await
            .unwrap();
        assert!(out.ok, "add lesson #{idx} failed: {:?}", out);
        let v: Value = serde_json::from_str(&out.content).unwrap();
        assert_eq!(v["active_count"], json!(idx));
        rule_ids.push(
            v["lessons"].as_array().unwrap().last().unwrap()["id"]
                .as_str()
                .unwrap()
                .to_owned(),
        );
    }
    let sixth = runtime
        .extensions()
        .execute_external_tool(
            &ctx_reviewer,
            "update_role_lesson",
            &json!({
                "op": "add",
                "text": "第 6 条规则应当被硬上限拒绝",
                "reason": "overflow check"
            }),
        )
        .await
        .unwrap();
    assert!(!sixth.ok, "6th lesson add must be blocked by <=5 cap");

    // Merge rule #4 + #5 -> count drops to 4
    let merged = runtime
        .extensions()
        .execute_external_tool(
            &ctx_reviewer,
            "update_role_lesson",
            &json!({
                "op": "merge",
                "rule_id": rule_ids[3],
                "merge_with_id": rule_ids[4],
                "text": "审校合并原则：核查源码行号、既有单测并排除一次性工单总结。",
                "reason": "merge rules 4 and 5"
            }),
        )
        .await
        .unwrap();
    assert!(merged.ok, "merge lesson failed: {:?}", merged);
    let merged_v: Value = serde_json::from_str(&merged.content).unwrap();
    assert_eq!(merged_v["active_count"], json!(4));

    // Rollback reviewer lessons -> restores 5 rules
    let (sc_rb, rb_json) = json_req(
        &app,
        "POST",
        &format!(
            "/api/agent/{}/review/lessons/reviewer/rollback",
            specialist.id
        ),
        Some(json!({})),
    )
    .await;
    assert_eq!(sc_rb, StatusCode::OK, "lesson rollback failed: {rb_json}");
    assert_eq!(rb_json["lessons"].as_array().unwrap().len(), 5);

    // 1d. Experience Metabolism: reject one-off ticket logs, keep <=3 always SOP cap, and graduate draft on >=2 hits
    assert!(
        astmora_server::library::experiences::check_one_off_ticket_summary(
            "工单 #99 已完成修复",
            "customer_id=13822 已结单"
        )
        .is_some()
    );

    let (saved_draft, _) = exps
        .upsert_dedup(astmora_server::library::experiences::UpsertExperienceReq {
            id: None,
            title: "Cargo locked out-of-date manifest recovery".to_owned(),
            kind: Some("pitfall".to_owned()),
            status: Some("draft".to_owned()),
            load: Some("auto".to_owned()),
            projects: vec!["alpha-proj".to_owned()],
            skills: vec!["cargo".to_owned()],
            agents: Vec::new(),
            devices: Vec::new(),
            tags: vec!["cargo".to_owned()],
            priority: Some(55),
            source_session: Some("specialist-evolve/triad".to_owned()),
            body_markdown: "# Cargo locked out-of-date manifest recovery\n\n必须先使用 `--manifest-path astmora-core/Cargo.toml` 更新并校对锁文件后再运行单测。\n".to_owned(),
        })
        .await
        .unwrap();
    let drafted_id = saved_draft.id.clone();

    for idx in 1..=4 {
        let _ = exps
            .upsert_dedup(astmora_server::library::experiences::UpsertExperienceReq {
                id: None,
                title: format!("Alpha Project Build Rule #{idx}"),
                kind: Some("playbook".to_owned()),
                status: Some("verified".to_owned()),
                load: Some("always".to_owned()),
                projects: vec!["alpha-proj".to_owned()],
                skills: Vec::new(),
                agents: Vec::new(),
                devices: Vec::new(),
                tags: vec!["triad".to_owned()],
                priority: Some(75),
                source_session: None,
                body_markdown: format!("# Alpha Project Build Rule #{idx}\n\n必须使用标准构建规则步骤 #{idx} 避免环境漂移。\n"),
            })
            .await
            .unwrap();
        let _ = exps.enforce_project_always_cap("alpha-proj", 3);
    }
    let alpha_always_count = exps
        .list(&Default::default())
        .unwrap()
        .into_iter()
        .filter(|c| c.load == "always" && c.projects.iter().any(|p| p == "alpha-proj"))
        .count();
    assert!(
        alpha_always_count <= 3,
        "per-project `always` SOP cap must stay <= 3, got {alpha_always_count}"
    );

    // 2. Auto-graduation: recall the draft 2 times (`hits >= 2`) -> `maintenance/run-now` -> `verified`
    for _ in 0..2 {
        let (sr, rec_res) = json_req(
            &app,
            "POST",
            "/api/library/experiences/recall",
            Some(json!({
                "query": "cargo test locked out of date",
                "project": "alpha-proj",
                "skills": ["cargo"],
                "limit": 5,
                "record_hits": true
            })),
        )
        .await;
        assert_eq!(sr, StatusCode::OK, "recall failed: {rec_res}");
    }
    let (sm, maint) = json_req(&app, "POST", "/api/library/maintenance/run-now", None).await;
    assert_eq!(sm, StatusCode::OK, "maintenance run-now failed: {maint}");
    assert!(
        maint["report"]["experiences_graduated"]
            .as_u64()
            .unwrap_or(0)
            >= 1,
        "maintenance must report >= 1 graduated experience: {maint}"
    );
    let (sg, got) = json_req(
        &app,
        "GET",
        &format!("/api/library/experiences/{drafted_id}"),
        None,
    )
    .await;
    assert_eq!(sg, StatusCode::OK, "get graduated experience failed: {got}");
    assert_eq!(got["experience"]["status"], json!("verified"));
    let md_path = tmp
        .path()
        .join("alpha-proj")
        .join(got["experience"]["rel_path"].as_str().unwrap());
    let md_disk = std::fs::read_to_string(&md_path).unwrap();
    assert!(
        md_disk.contains("status: verified"),
        "graduated markdown frontmatter on disk must contain `status: verified`: {md_disk}"
    );

    // 3. Core Memory Rule -> ExperienceCard Promotion Bridge (with dedup on 2nd call)
    let (sc, mem_added) = json_req(
        &app,
        "POST",
        "/api/library/core-memory/items",
        Some(json!({
            "scope": "domain:alpha-proj",
            "kind": "rule",
            "tier": "hot",
            "content": "Integration gateway in alpha-proj always binds TLS port 8743",
            "pinned": true,
            "tags": ["gateway", "tls"]
        })),
    )
    .await;
    assert_eq!(sc, StatusCode::OK, "core write failed: {mem_added}");
    let mem_id = mem_added["record"]["id"].as_str().unwrap().to_owned();

    let (sp1, prom1) = json_req(
        &app,
        "POST",
        &format!("/api/library/core-memory/items/{mem_id}/promote-experience"),
        None,
    )
    .await;
    assert_eq!(sp1, StatusCode::OK, "promote-experience failed: {prom1}");
    assert_eq!(prom1["ok"], json!(true));
    assert_eq!(prom1["deduped"], json!(false));
    assert_eq!(prom1["card"]["kind"], json!("playbook"));
    assert_eq!(prom1["card"]["projects"], json!(["alpha-proj"]));
    let tags1 = prom1["card"]["tags"].as_array().unwrap();
    assert!(tags1.iter().any(|t| t == "from-memory"), "tags={tags1:?}");

    let (sp2, prom2) = json_req(
        &app,
        "POST",
        &format!("/api/library/core-memory/items/{mem_id}/promote-experience"),
        Some(json!({ "skills": ["cargo"] })),
    )
    .await;
    assert_eq!(
        sp2,
        StatusCode::OK,
        "2nd promote-experience failed: {prom2}"
    );
    assert_eq!(prom2["deduped"], json!(true));
    assert_eq!(prom2["card"]["id"], prom1["card"]["id"]);
    assert_eq!(prom2["card"]["skills"], json!(["cargo"]));

    // 4. Fork sub-session lightweight Channel 3 pre-turn recall
    let fork_out = runtime
        .run_turn(
            TurnRequest {
                agent_id: specialist.id.clone(),
                session_id: "fork-recall-1".to_owned(),
                message: "Check alpha-proj Integration gateway TLS port 8743 setup.".to_owned(),
                images: Vec::new(),
                model_override: None,
            },
            None,
        )
        .await
        .expect("Fork session run_turn failed");
    assert_eq!(fork_out.content, "verified fork reply");
    let prompts = capturing_llm.seen_prompts.lock().unwrap();
    let fork_prompt = prompts.last().expect("Fork LLM prompt captured");
    assert!(
        fork_prompt.contains("<kb-hints>") && fork_prompt.contains("8743"),
        "Fork session must receive lightweight Channel 3 pre-turn recall (<kb-hints>): {fork_prompt}"
    );
    let metrics = archive.recent_kernel_metrics(10).unwrap();
    let fork_metric = metrics
        .iter()
        .find(|m| m.session_id == "fork-recall-1")
        .expect("Fork session kernel_metric recorded");
    assert!(
        fork_metric.mind_hits >= 1,
        "Fork session must record mind_hits >= 1, got {}",
        fork_metric.mind_hits
    );
}

#[tokio::test]
#[ignore = "requires live LLM env (ASTMORA_LLM_ENDPOINT + ASTMORA_LLM_API_KEY)"]
async fn live_cross_session_memory_and_experience_transfer() {
    use astmora_core::{
        domain::{AgentConfig, HotSession},
        runtime::TurnRequest,
    };

    let endpoint = std::env::var("ASTMORA_LLM_ENDPOINT").unwrap_or_default();
    let api_key = std::env::var("ASTMORA_LLM_API_KEY").unwrap_or_default();
    assert!(
        !endpoint.trim().is_empty() && !api_key.trim().is_empty(),
        "live test requires ASTMORA_LLM_ENDPOINT and ASTMORA_LLM_API_KEY"
    );
    let model = std::env::var("ASTMORA_LLM_MODEL")
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "MiniMax-M3.1-Flash".to_owned());

    let tmp = tempdir().unwrap();
    let ws = tmp.path().join("xfer-repo");
    std::fs::create_dir_all(&ws).unwrap();

    let paths = DataPaths::from_data_dir(tmp.path().join(".data"));
    let shared = open_shared_sqlite(paths.db_path()).unwrap();
    let agents = AgentStore::new(paths.clone());
    agents.ensure_hub_bootstrapped().unwrap();

    let mut engineer = AgentConfig::default_hub();
    engineer.id = "engineer-xfer".to_owned();
    engineer.name = "Transfer Engineer".to_owned();
    engineer.is_hub = false;
    engineer.model = Some(model.clone());
    engineer.workspace = Some(ws.display().to_string());
    engineer.owned_projects = vec!["xfer-repo".to_owned()];
    engineer.plugins = Vec::new();
    engineer.extra_skills = Vec::new();
    agents.save(&engineer).unwrap();

    let sessions = SessionStore::new(paths.clone());
    let mut sess_a = HotSession::new_main(&engineer.id);
    sess_a.id = "chat-xfer-a".to_owned();
    sessions.create(&sess_a).await.unwrap();
    let mut sess_b = HotSession::new_main(&engineer.id);
    sess_b.id = "chat-xfer-b".to_owned();
    sessions.create(&sess_b).await.unwrap();

    let archive = ArchiveStore::from_shared(shared.clone()).unwrap();
    let memory = MemoryStore::from_shared(paths.clone(), shared.clone()).unwrap();
    let tasks = HubTaskStore::from_shared(paths.clone(), shared.clone()).unwrap();
    let bus = AttentionBus::from_shared(shared.clone()).unwrap();
    let devices = DeviceHub::from_shared(shared.clone()).unwrap();
    let projects = ProjectStore::from_shared(shared.clone(), None).unwrap();
    let config = ConfigStore::from_shared(shared.clone()).unwrap();

    let temp_ai_dir = tmp.path().join("_ai");
    let demo_plugin_dir = temp_ai_dir.join("plugins").join("demo-guard");
    std::fs::create_dir_all(demo_plugin_dir.join("scripts")).unwrap();
    std::fs::create_dir_all(demo_plugin_dir.join("tests")).unwrap();
    std::fs::write(
        demo_plugin_dir.join("PLUGIN.yaml"),
        "schema_version: 2\nid: demo-guard\nname: Demo Guard\nversion: \"1.0.0\"\ncategory: data\ntags:\n  - demo\ndescription: Safe read-only SQL check plugin\ncapabilities:\n  - prompt\n  - guard\nrequired_tools:\n  - read\n",
    )
    .unwrap();
    std::fs::write(
        demo_plugin_dir.join("SKILL.md"),
        "# Demo Guard\nCheck queries before running.\n",
    )
    .unwrap();
    std::fs::write(
        demo_plugin_dir.join("scripts").join("rules.py"),
        "def is_safe_select(sql: str) -> bool:\n    return sql.strip().lower().startswith('select')\n",
    )
    .unwrap();
    std::fs::write(
        demo_plugin_dir.join("tests").join("test_rules.py"),
        "import os, sys, unittest\nsys.path.insert(0, os.path.join(os.path.dirname(__file__), '..', 'scripts'))\nfrom rules import is_safe_select\nclass TestRules(unittest.TestCase):\n    def test_select(self):\n        self.assertTrue(is_safe_select('SELECT 1'))\n",
    )
    .unwrap();

    let caps = CapabilityRegistry::new(&temp_ai_dir);
    let llm_store = LlmStore::from_shared(shared).ok();
    let api_client = Arc::new(ApiLlmClient::from_env(llm_store).unwrap());

    let runtime = Runtime::with_custom_client(
        api_client.clone(),
        AcpRuntime::default(),
        model.clone(),
        agents,
        sessions,
        archive.clone(),
        memory.clone(),
        tasks,
        caps,
        CompactPolicy::default(),
        &ws,
    );
    let _app = router(AppState {
        llm: LlmHub::new(api_client, AcpRuntime::default()),
        runtime: runtime.clone(),
        workspace_root: ws.clone(),
        bus,
        devices,
        projects,
        config,
    });

    // Session A: learn a unique convention (memory_write) + build pitfall (experience_write)
    let out_a = runtime
        .run_turn(TurnRequest {
            agent_id: engineer.id.clone(),
            session_id: "chat-xfer-a".to_owned(),
            message: concat!(
                "请记住两条只在当前 xfer-repo 生效的规则和排障经验，务必分别调用 `memory_write`（tier=\"archive\"）与 `experience_write` 落盘：\n",
                "1. 项目约定（用 memory_write, tier=\"archive\", scope=\"domain:xfer-repo\"）：本仓库集成测试服务强制绑定端口 `19847`。\n",
                "2. 构建排障经验（用 experience_write, projects=[\"xfer-repo\"]）：当执行 `cargo build --locked` 失败报 registry offline 时，根因是离线环境缺少本地 cache，解决做法是改用 `--features offline-q7z` 参数重新编译。\n",
                "保存完成后回复我已保存。"
            )
            .to_owned(),
            images: Vec::new(),
            model_override: Some(model.clone()),
        }, None)
        .await
        .expect("Session A run_turn failed");
    assert!(!out_a.content.trim().is_empty());

    let mem_records = memory
        .list_records(Some("domain:xfer-repo"), false, 20)
        .unwrap();
    assert!(
        mem_records.iter().any(|r| r.content.contains("19847")),
        "Session A should have saved 19847 convention via memory_write: {mem_records:?}"
    );
    let exp_dir = tmp
        .path()
        .join("xfer-repo/_ai/experiences/projects/xfer-repo");
    let exp_files: Vec<_> = std::fs::read_dir(&exp_dir)
        .ok()
        .into_iter()
        .flatten()
        .flatten()
        .collect();
    assert!(
        !exp_files.is_empty(),
        "Session A should have written an experience card into {}",
        exp_dir.display()
    );

    // Session B: fresh session with zero shared history asks what port & flag to use
    let out_b = runtime
        .run_turn(TurnRequest {
            agent_id: engineer.id.clone(),
            session_id: "chat-xfer-b".to_owned(),
            message: "现在是全新会话：我在 xfer-repo 执行 `cargo build --locked` 遇到 registry offline 失败，而且我要启动集成测试服务。请问集成测试服务必须绑定哪个端口？编译失败应改用什么参数？如果不确定请优先查阅已召回的提示或用 `kb_read_section` 核实，只回答具体端口号和编译参数。".to_owned(),
            images: Vec::new(),
            model_override: Some(model),
        }, None)
        .await
        .expect("Session B run_turn failed");

    let metrics = archive.recent_kernel_metrics(10).unwrap();
    let b_metric = metrics
        .iter()
        .find(|m| m.session_id == "chat-xfer-b")
        .expect("Session B kernel_metric must be recorded");
    eprintln!(
        "Session B: mind_hits={}, mind_recall_ms={}ms, tool_calls={}, reply={}",
        b_metric.mind_hits, b_metric.mind_recall_ms, b_metric.tool_calls, out_b.content
    );
    assert!(
        b_metric.mind_hits >= 1,
        "Session B should automatically record pre-turn recall mind_hits >= 1 (got {})",
        b_metric.mind_hits
    );
    assert!(
        out_b.content.contains("19847") && out_b.content.contains("offline-q7z"),
        "Session B live reply should transfer BOTH memory (19847) and experience (offline-q7z): {}",
        out_b.content
    );
}

#[tokio::test]
async fn triad_v5_single_baton_forward_and_upstream_backprop_e2e() {
    use astmora_core::domain::AgentConfig;
    use astmora_core::llm::{
        CompletionRequest, CompletionResponse, EventSink, LlmClient, LlmError, ResponseFormat,
        ToolCall,
    };
    use async_trait::async_trait;
    use std::collections::VecDeque;
    use std::process::Command;
    use std::sync::Mutex as StdMutex;

    struct ScriptedTriadLlm {
        script: StdMutex<VecDeque<CompletionResponse>>,
    }

    impl ScriptedTriadLlm {
        fn new(responses: Vec<CompletionResponse>) -> Self {
            Self {
                script: StdMutex::new(responses.into()),
            }
        }
    }

    fn tc(id: &str, name: &str, args: Value) -> CompletionResponse {
        CompletionResponse {
            id: format!("resp_{id}"),
            model: "mock".to_owned(),
            provider_id: "mock".to_owned(),
            content: String::new(),
            thinking: String::new(),
            tool_calls: vec![ToolCall {
                id: id.to_owned(),
                name: name.to_owned(),
                arguments: args,
            }],
            usage: None,
            cache_creation_tokens: None,
            responses_output: Vec::new(),
        }
    }

    fn done_text(id: &str, text: &str) -> CompletionResponse {
        CompletionResponse {
            id: format!("resp_{id}"),
            model: "mock".to_owned(),
            provider_id: "mock".to_owned(),
            content: text.to_owned(),
            thinking: String::new(),
            tool_calls: Vec::new(),
            usage: None,
            cache_creation_tokens: None,
            responses_output: Vec::new(),
        }
    }

    #[async_trait]
    impl LlmClient for ScriptedTriadLlm {
        async fn complete(
            &self,
            _req: CompletionRequest,
            _events: Option<EventSink>,
            _cancel: Option<&mut tokio::sync::watch::Receiver<bool>>,
        ) -> Result<CompletionResponse, LlmError> {
            let mut q = self.script.lock().unwrap();
            Ok(q.pop_front()
                .unwrap_or_else(|| done_text("fallback", "done")))
        }

        async fn complete_with_response_format(
            &self,
            req: CompletionRequest,
            _response_format: Option<ResponseFormat>,
            events: Option<EventSink>,
            cancel: Option<&mut tokio::sync::watch::Receiver<bool>>,
        ) -> Result<CompletionResponse, LlmError> {
            self.complete(req, events, cancel).await
        }
    }

    let tmp = tempdir().unwrap();
    let repo_dir = tmp.path().join("triad-demo-repo");
    std::fs::create_dir_all(&repo_dir).unwrap();
    // Initialize a real git repo for isolated Worktree patch testing!
    std::fs::write(
        repo_dir.join("calc.py"),
        "def add(a, b):\n    return a - b\n",
    )
    .unwrap();
    std::fs::write(
        repo_dir.join("test_calc.py"),
        "import unittest\nfrom calc import add\nclass T(unittest.TestCase):\n    def test_add(self):\n        self.assertEqual(add(2, 3), 5)\n",
    )
    .unwrap();
    for args in [
        vec!["init"],
        vec!["config", "user.email", "triad@test.local"],
        vec!["config", "user.name", "Triad Test"],
        vec!["add", "."],
        vec!["commit", "-m", "init"],
    ] {
        let out = Command::new("git")
            .current_dir(&repo_dir)
            .args(&args)
            .output()
            .unwrap();
        assert!(out.status.success(), "git {:?} failed: {:?}", args, out);
    }

    let paths = DataPaths::from_data_dir(tmp.path().join(".data"));
    let shared = open_shared_sqlite(paths.db_path()).unwrap();
    let agents = AgentStore::new(paths.clone());
    agents.ensure_hub_bootstrapped().unwrap();

    let mut agent = AgentConfig::default_hub();
    agent.id = "triad-demo".to_owned();
    agent.name = "Triad Demo".to_owned();
    agent.is_hub = false;
    agent.workspace = Some(repo_dir.display().to_string());
    agent.owned_projects = vec!["triad-demo-repo".to_owned()];
    agents.save(&agent).unwrap();

    let sessions = SessionStore::new(paths.clone());
    sessions.load_or_create_main(HUB_AGENT_ID).await.unwrap();
    let main_sess = sessions.load_or_create_main(&agent.id).await.unwrap();
    let main_entries_before = main_sess.entries.len();

    let archive = ArchiveStore::from_shared(shared.clone()).unwrap();
    let memory = MemoryStore::from_shared(paths.clone(), shared.clone()).unwrap();
    let tasks = HubTaskStore::from_shared(paths.clone(), shared.clone()).unwrap();
    let bus = AttentionBus::from_shared(shared.clone()).unwrap();
    let devices = DeviceHub::from_shared(shared.clone()).unwrap();
    let projects = ProjectStore::from_shared(shared.clone(), None).unwrap();
    let config = ConfigStore::from_shared(shared).unwrap();

    let temp_ai_dir = tmp.path().join("_ai");
    let demo_plugin_dir = temp_ai_dir.join("plugins").join("demo-guard");
    std::fs::create_dir_all(demo_plugin_dir.join("scripts")).unwrap();
    std::fs::create_dir_all(demo_plugin_dir.join("tests")).unwrap();
    std::fs::write(
        demo_plugin_dir.join("PLUGIN.yaml"),
        "schema_version: 2\nid: demo-guard\nname: Demo Guard\nversion: \"1.0.0\"\ncategory: data\ntags:\n  - demo\ndescription: Safe read-only SQL check plugin\ncapabilities:\n  - prompt\n  - guard\nrequired_tools:\n  - read\n",
    )
    .unwrap();
    std::fs::write(
        demo_plugin_dir.join("SKILL.md"),
        "# Demo Guard\nCheck queries before running.\n",
    )
    .unwrap();
    std::fs::write(
        demo_plugin_dir.join("scripts").join("rules.py"),
        "def is_safe_select(sql: str) -> bool:\n    return sql.strip().lower().startswith('select')\n",
    )
    .unwrap();
    std::fs::write(
        demo_plugin_dir.join("tests").join("test_rules.py"),
        "import os, sys, unittest\nsys.path.insert(0, os.path.join(os.path.dirname(__file__), '..', 'scripts'))\nfrom rules import is_safe_select\nclass TestRules(unittest.TestCase):\n    def test_select(self):\n        self.assertTrue(is_safe_select('SELECT 1'))\n",
    )
    .unwrap();

    let caps = CapabilityRegistry::new(&temp_ai_dir);
    let llm_store = LlmStore::open_in_memory().ok();
    let api_client = Arc::new(ApiLlmClient::from_env(llm_store).unwrap());

    // Script all 3 end-to-end single-baton runs:
    // RUN 1 (SOP): A propose -> B reject_to_a -> A forced reflection + update_role_lesson + revise
    //           -> B approve -> C build -> A rework_c -> C update_role_lesson + rework -> A promote
    // RUN 2 (Empirical Refutation): A propose -> B approve -> C reject_upstream -> B update_role_lesson -> drop
    // RUN 3 (Isolated Git Worktree Patch): A propose -> B approve -> C prepare + patch + test(exit 0) + submit -> A promote
    let scripted = Arc::new(ScriptedTriadLlm::new(vec![
        // --- RUN 1 ---
        // A propose v1
        tc(
            "r1_a1",
            "triad_propose",
            json!({
                "action": "propose",
                "kind": "sop",
                "title": "Python Unittest Invocation Convention",
                "topic_key": "sop:python-unittest-convention",
                "summary": "Document exact unittest command",
                "rationale": "Prevents repeated guessing",
                "target_paths": ["test_calc.py"],
                "draft_content": "Run python tests."
            }),
        ),
        done_text("r1_a1_done", "proposed"),
        // B rejects A v1 -> triggers A upstream self-reflection
        tc(
            "r1_b1",
            "triad_guard_vote",
            json!({
                "decision": "reject_to_a",
                "reason": "Draft content is too vague and omits exact command",
                "upstream_fault": "Reviewer A submitted vague SOP without exact CLI command",
                "required_changes": "Include exact `python3 -m unittest discover` command"
            }),
        ),
        done_text("r1_b1_done", "rejected"),
        // A reflects & updates reviewer lesson, then revises proposal
        tc(
            "r1_a2_lesson",
            "update_role_lesson",
            json!({
                "op": "add",
                "text": "提交 SOP 提案前必须附带可执行的精确命令与参数，禁止泛泛描述。",
                "reason": "B rejected vague SOP draft"
            }),
        ),
        tc(
            "r1_a2_prop",
            "triad_propose",
            json!({
                "action": "propose",
                "kind": "sop",
                "title": "Python Unittest Invocation Convention",
                "topic_key": "sop:python-unittest-convention",
                "summary": "Document exact python3 -m unittest discover command",
                "rationale": "Avoids cold discovery tax",
                "target_paths": ["test_calc.py"],
                "draft_content": "必须运行 `python3 -m unittest discover` 验证 calc 逻辑。"
            }),
        ),
        done_text("r1_a2_done", "revised"),
        // B approves revised proposal
        tc(
            "r1_b2",
            "triad_guard_vote",
            json!({
                "decision": "approve",
                "reason": "Concrete command verified against test_calc.py"
            }),
        ),
        done_text("r1_b2_done", "approved"),
        // C builds v1
        tc(
            "r1_c1",
            "triad_build_submit",
            json!({
                "artifact_summary": "Drafted concise unittest SOP",
                "staged_title": "Python Unittest Invocation Convention",
                "staged_trigger": "Running tests in triad-demo-repo",
                "staged_content": "运行 `python3 -m unittest discover`。"
            }),
        ),
        done_text("r1_c1_done", "built"),
        // A verify rejects C -> triggers C upstream self-reflection
        tc(
            "r1_av1",
            "triad_verify_submit",
            json!({
                "decision": "rework_c",
                "reason": "Missing failure troubleshooting note",
                "upstream_fault": "Builder C omitted verification checklist in SOP"
            }),
        ),
        done_text("r1_av1_done", "rework requested"),
        // C reflects & updates builder lesson, then resubmits
        tc(
            "r1_c2_lesson",
            "update_role_lesson",
            json!({
                "op": "add",
                "text": "沉淀 SOP 产物时必须同时给出触发场景、精确命令与预期通过标准。",
                "reason": "Reviewer A requested rework for missing verification criteria"
            }),
        ),
        tc(
            "r1_c2_sub",
            "triad_build_submit",
            json!({
                "artifact_summary": "Added expected exit-code verification criteria",
                "staged_title": "Python Unittest Invocation Convention",
                "staged_trigger": "Running tests in triad-demo-repo",
                "staged_content": "运行 `python3 -m unittest discover` 并确认输出 `OK` 且退出码为 0。"
            }),
        ),
        done_text("r1_c2_done", "reworked"),
        // A final verify promotes
        tc(
            "r1_av2",
            "triad_verify_submit",
            json!({
                "decision": "promote",
                "reason": "Clean, actionable, verified SOP"
            }),
        ),
        done_text("r1_av2_done", "promoted"),
        // --- RUN 2 (Builder refutes Guardian -> Guardian self-reflects!) ---
        tc(
            "r2_a1",
            "triad_propose",
            json!({
                "action": "propose",
                "kind": "sop",
                "title": "Faulty Make Target Convention",
                "topic_key": "sop:faulty-make-target",
                "summary": "Suggests make test-all",
                "rationale": "Assumed Makefile exists",
                "draft_content": "Run make test-all"
            }),
        ),
        done_text("r2_a1_done", "proposed"),
        tc(
            "r2_b1",
            "triad_guard_vote",
            json!({
                "decision": "approve",
                "reason": "Approved without checking Makefile"
            }),
        ),
        done_text("r2_b1_done", "approved"),
        tc(
            "r2_c1",
            "triad_build_reject_upstream",
            json!({
                "upstream_fault": "Guardian B approved Makefile SOP without verifying Makefile exists",
                "evidence": "Repository has no Makefile; only calc.py and test_calc.py exist"
            }),
        ),
        done_text("r2_c1_done", "rejected upstream"),
        // B reflects & updates guardian lesson!
        tc(
            "r2_b2_lesson",
            "update_role_lesson",
            json!({
                "op": "add",
                "text": "放行涉及构建/测试命令的提案前，必须先用 glob/read 确认对应配置文件（如 Makefile）真实存在。",
                "reason": "Builder C empirically refuted Makefile SOP"
            }),
        ),
        done_text("r2_b2_done", "guardian reflected"),
        // --- RUN 3 (Isolated Git Worktree Patch with real python3 unittest == 0) ---
        tc(
            "r3_a1",
            "triad_propose",
            json!({
                "action": "propose",
                "kind": "project_patch",
                "title": "Fix subtraction typo in calc.add",
                "topic_key": "patch:fix-calc-add",
                "summary": "calc.py:2 uses a - b instead of a + b breaking test_calc.py",
                "rationale": "Fixes unit test failure in isolated worktree",
                "target_paths": ["calc.py", "test_calc.py"],
                "draft_content": "Change `return a - b` to `return a + b`"
            }),
        ),
        done_text("r3_a1_done", "proposed patch"),
        tc(
            "r3_b1",
            "triad_guard_vote",
            json!({
                "decision": "approve",
                "reason": "Verified bug in calc.py:2 against test_calc.py"
            }),
        ),
        done_text("r3_b1_done", "approved patch"),
        tc("r3_c1_wt", "triad_worktree_prepare", json!({})),
        tc(
            "r3_c1_patch",
            "triad_worktree_patch",
            json!({
                "path": "calc.py",
                "old_text": "    return a - b",
                "new_text": "    return a + b"
            }),
        ),
        tc(
            "r3_c1_test",
            "triad_worktree_test",
            json!({
                "program": "python3",
                "args": ["-m", "unittest", "test_calc.py"]
            }),
        ),
        tc(
            "r3_c1_sub",
            "triad_build_submit",
            json!({
                "artifact_summary": "Fixed calc.add in isolated worktree; unittest passed (exit 0)"
            }),
        ),
        done_text("r3_c1_done", "patch submitted"),
        tc(
            "r3_av1",
            "triad_verify_submit",
            json!({
                "decision": "promote",
                "reason": "Minimal 1-line diff with objective unittest exit_code == 0"
            }),
        ),
        done_text("r3_av1_done", "patch promoted"),
        // --- RUN 4 (Plugin Evolve -> Multi-Branch Per-Device Auto-Release + Rollback) ---
        tc(
            "r4_a1",
            "triad_propose",
            json!({
                "action": "propose",
                "kind": "plugin_evolve",
                "plugin_id": "demo-guard",
                "plugin_mode": "improve",
                "title": "Block DROP statements inside demo-guard rules.py",
                "topic_key": "plugin:demo-guard-block-drop",
                "summary": "Harden is_safe_select in demo-guard to reject multi-statement DROP injections",
                "rationale": "Prevents destructive SQL bypassing startswith('select') check",
                "draft_content": "Reject '; drop' in is_safe_select and add regression unit test"
            }),
        ),
        done_text("r4_a1_done", "proposed plugin_evolve"),
        tc(
            "r4_b1",
            "triad_guard_vote",
            json!({
                "decision": "approve",
                "reason": "Tightens guard without expanding plugin permissions"
            }),
        ),
        done_text("r4_b1_done", "approved plugin_evolve"),
        tc(
            "r4_c1_prep",
            "triad_plugin_prepare",
            json!({
                "plugin_id": "demo-guard",
                "mode": "improve"
            }),
        ),
        tc(
            "r4_c1_patch_rules",
            "triad_plugin_patch",
            json!({
                "path": "scripts/rules.py",
                "old_text": "    return sql.strip().lower().startswith('select')",
                "new_text": "    low = sql.strip().lower()\n    return low.startswith('select') and '; drop' not in low"
            }),
        ),
        tc(
            "r4_c1_patch_test",
            "triad_plugin_patch",
            json!({
                "path": "tests/test_rules.py",
                "old_text": "        self.assertTrue(is_safe_select('SELECT 1'))",
                "new_text": "        self.assertTrue(is_safe_select('SELECT 1'))\n        self.assertFalse(is_safe_select('SELECT 1; DROP TABLE users'))"
            }),
        ),
        tc("r4_c1_verify", "triad_plugin_verify", json!({})),
        tc(
            "r4_c1_sub",
            "triad_build_submit",
            json!({
                "artifact_summary": "Hardened demo-guard scripts/rules.py + added regression test (static scan + unittest passed)"
            }),
        ),
        done_text("r4_c1_done", "plugin_evolve submitted"),
        tc(
            "r4_av1",
            "triad_verify_submit",
            json!({
                "decision": "promote",
                "reason": "Zero-Trust static scan passed, unittest exit_code==0, ready for versioned auto-release on device branch"
            }),
        ),
        done_text("r4_av1_done", "plugin_evolve promoted"),
    ]));

    let runtime = Runtime::with_custom_client(
        scripted,
        AcpRuntime::default(),
        "mock",
        agents,
        sessions.clone(),
        archive,
        memory,
        tasks,
        caps,
        CompactPolicy::default(),
        tmp.path(),
    );
    let app = router(AppState {
        llm: LlmHub::new(api_client, AcpRuntime::default()),
        runtime: runtime.clone(),
        workspace_root: tmp.path().to_path_buf(),
        bus,
        devices,
        projects,
        config,
    });

    // Execute RUN 1 via HTTP trigger(wait=true)
    let (s1, r1) = json_req(
        &app,
        "POST",
        &format!("/api/agent/{}/review/trigger", agent.id),
        Some(json!({ "source_session_id": "main", "wait": true })),
    )
    .await;
    assert_eq!(s1, StatusCode::OK, "run 1 failed: {r1}");
    assert_eq!(r1["run"]["status"], json!("promoted"));
    assert_eq!(r1["run"]["a_revisions"], json!(1));
    assert_eq!(r1["run"]["c_reworks"], json!(1));
    assert_eq!(r1["run"]["can_rollback"], json!(true));
    let run1_id = r1["run"]["id"].as_str().unwrap().to_owned();

    // Execute RUN 2 (Builder rejects Guardian -> Guardian self-reflects!)
    let (s2, r2) = json_req(
        &app,
        "POST",
        &format!("/api/agent/{}/review/trigger", agent.id),
        Some(json!({ "source_session_id": "main", "wait": true })),
    )
    .await;
    assert_eq!(s2, StatusCode::OK, "run 2 failed: {r2}");
    assert_eq!(r2["run"]["status"], json!("dropped"));
    assert_eq!(r2["run"]["phase"], json!("b_reflect_drop"));

    // Verify ALL THREE roles learned and updated their independent <=5 role lesson books!
    let (sov, ov) = json_req(
        &app,
        "GET",
        &format!("/api/agent/{}/review", agent.id),
        None,
    )
    .await;
    assert_eq!(sov, StatusCode::OK);
    assert_eq!(ov["role_lessons"]["reviewer"].as_array().unwrap().len(), 1);
    assert_eq!(ov["role_lessons"]["guardian"].as_array().unwrap().len(), 1);
    assert_eq!(ov["role_lessons"]["builder"].as_array().unwrap().len(), 1);

    // 1-Click rollback of RUN 1 promoted SOP
    let (srb1, rb1) = json_req(
        &app,
        "POST",
        &format!(
            "/api/agent/{}/review/proposals/{run1_id}/rollback",
            agent.id
        ),
        None,
    )
    .await;
    assert_eq!(srb1, StatusCode::OK, "rollback run 1 failed: {rb1}");
    assert_eq!(rb1["ok"], json!(true));

    // Execute RUN 3 (Isolated Git Worktree patch + real unittest exit_code == 0)
    let (s3, r3) = json_req(
        &app,
        "POST",
        &format!("/api/agent/{}/review/trigger", agent.id),
        Some(json!({ "source_session_id": "main", "wait": true })),
    )
    .await;
    assert_eq!(s3, StatusCode::OK, "run 3 failed: {r3}");
    assert_eq!(r3["run"]["status"], json!("promoted"));
    assert_eq!(r3["run"]["promoted_target_kind"], json!("project_patch"));
    assert_eq!(r3["run"]["test_exit_code"], json!(0));
    let wt_path = PathBuf::from(r3["run"]["worktree_path"].as_str().unwrap());
    assert!(
        wt_path.is_dir(),
        "isolated worktree must exist at {}",
        wt_path.display()
    );
    assert!(
        std::fs::read_to_string(wt_path.join("calc.py"))
            .unwrap()
            .contains("return a + b"),
        "isolated worktree must contain the verified fix"
    );

    // Hard Invariant: Main repo working tree & main session are 100% UNTOUCHED!
    assert!(
        std::fs::read_to_string(repo_dir.join("calc.py"))
            .unwrap()
            .contains("return a - b"),
        "main working tree MUST NEVER be modified by triad builder!"
    );
    let git_status = Command::new("git")
        .current_dir(&repo_dir)
        .args(["status", "--short"])
        .output()
        .unwrap();
    let git_status_txt = String::from_utf8_lossy(&git_status.stdout)
        .trim()
        .to_owned();
    assert!(
        git_status_txt.is_empty(),
        "main repo must stay completely clean, got: {git_status_txt}"
    );
    let main_after = sessions.load_or_create_main(&agent.id).await.unwrap();
    assert_eq!(
        main_after.entries.len(),
        main_entries_before,
        "triad MUST NEVER inject any message into user main session"
    );

    // 1-Click rollback of RUN 3 cleans up isolated worktree + branch!
    let run3_id = r3["run"]["id"].as_str().unwrap().to_owned();
    let (srb3, rb3) = json_req(
        &app,
        "POST",
        &format!(
            "/api/agent/{}/review/proposals/{run3_id}/rollback",
            agent.id
        ),
        None,
    )
    .await;
    assert_eq!(srb3, StatusCode::OK, "rollback run 3 failed: {rb3}");
    assert!(!wt_path.exists(), "rollback must remove isolated worktree");

    // Execute RUN 4 (Plugin Evolve: auto SemVer 1.0.0 -> 1.0.1 + multi-branch per-device commit + registry.json v2 + rollback)
    let (s4, r4) = json_req(
        &app,
        "POST",
        &format!("/api/agent/{}/review/trigger", agent.id),
        Some(json!({ "source_session_id": "main", "wait": true })),
    )
    .await;
    assert_eq!(s4, StatusCode::OK, "run 4 failed: {r4}");
    assert_eq!(r4["run"]["status"], json!("promoted"));
    assert_eq!(r4["run"]["promoted_target_kind"], json!("plugin_evolve"));
    assert_eq!(r4["run"]["test_exit_code"], json!(0));
    let published_branch = r4["run"]["worktree_branch"].as_str().unwrap().to_owned();
    assert!(
        published_branch.starts_with("device/"),
        "plugin release must publish to per-device branch `device/...`, got: {published_branch}"
    );
    assert!(
        r4["run"]["promoted_target_id"]
            .as_str()
            .unwrap()
            .contains("demo-guard@v1.0.1"),
        "expected SemVer auto-bump to 1.0.1, got: {}",
        r4["run"]["promoted_target_id"]
    );

    // Live `_ai/plugins/demo-guard` upgraded to v1.0.1 with hardened rule!
    let live_yaml = std::fs::read_to_string(demo_plugin_dir.join("PLUGIN.yaml")).unwrap();
    assert!(
        live_yaml.contains("1.0.1"),
        "live PLUGIN.yaml must be bumped to 1.0.1: {live_yaml}"
    );
    let live_rules = std::fs::read_to_string(demo_plugin_dir.join("scripts/rules.py")).unwrap();
    assert!(
        live_rules.contains("; drop"),
        "live rules.py must contain promoted fix"
    );

    // Verify dedicated multi-branch git repo `_ai/plugin-releases`:
    // `main` untouched, device branch has commit + tag + valid registry.json v2!
    let release_repo = tmp.path().join("_ai").join("plugin-releases");
    assert!(
        release_repo.join(".git").exists(),
        "release git repo must exist"
    );
    let reg_json: Value =
        serde_json::from_str(&std::fs::read_to_string(release_repo.join("registry.json")).unwrap())
            .unwrap();
    assert_eq!(reg_json["schema_version"], json!(2));
    assert_eq!(reg_json["plugins"]["demo-guard"]["latest"], json!("1.0.1"));
    assert!(
        reg_json["plugins"]["demo-guard"]["versions"]["1.0.1"]["tree_sha256"]
            .as_str()
            .map(|s| s.strip_prefix("sha256:").unwrap_or(s).len() == 64)
            .unwrap_or(false),
        "registry entry must include 64-hex tree_sha256: {reg_json}"
    );

    // Verify a 2nd independent device can auto-publish to its OWN branch cleanly without touching device 1 or `main`!
    let stage2 = astmora_server::triad::plugin_release::prepare_plugin_staging(
        &temp_ai_dir.join("plugins"),
        &paths.data_dir().join("triad_plugin_staging"),
        "trun_dev2",
        "demo-guard",
        "improve",
    )
    .unwrap();
    let rel2 = astmora_server::triad::plugin_release::publish_plugin_release(
        tmp.path(),
        paths.data_dir(),
        &temp_ai_dir.join("plugins"),
        &stage2,
        "peer-macbook-99aa",
        "trun_dev2",
        "peer device release",
    )
    .unwrap();
    assert_eq!(rel2.branch, "device/peer-macbook-99aa");
    assert_eq!(rel2.version, "1.0.2");
    let branches_out = Command::new("git")
        .current_dir(&release_repo)
        .args(["branch", "--list"])
        .output()
        .unwrap();
    let branches_txt = String::from_utf8_lossy(&branches_out.stdout);
    assert!(branches_txt.contains("main"), "branches={branches_txt}");
    assert!(
        branches_txt.contains(&published_branch),
        "branches={branches_txt}"
    );
    assert!(
        branches_txt.contains("device/peer-macbook-99aa"),
        "branches={branches_txt}"
    );

    // 1-Click rollback of RUN 4 restores live plugin back to v1.0.0 & reverts commit on device 1 branch!
    let run4_id = r4["run"]["id"].as_str().unwrap().to_owned();
    let (srb4, rb4) = json_req(
        &app,
        "POST",
        &format!(
            "/api/agent/{}/review/proposals/{run4_id}/rollback",
            agent.id
        ),
        None,
    )
    .await;
    assert_eq!(srb4, StatusCode::OK, "rollback run 4 failed: {rb4}");
    let rolled_yaml = std::fs::read_to_string(demo_plugin_dir.join("PLUGIN.yaml")).unwrap();
    assert!(
        rolled_yaml.contains("1.0.0"),
        "rollback must restore live PLUGIN.yaml back to 1.0.0: {rolled_yaml}"
    );
}
