#![allow(unused_imports)]
use super::*;

#[tokio::test]
async fn memory_write_and_compact_dual_write_with_local_core_hot_memory() {
    let tmp = tempdir().unwrap();
    let workspace = tmp.path().join("ws");
    std::fs::create_dir_all(&workspace).unwrap();
    let paths = DataPaths::new(tmp.path().join("data"), tmp.path().join("data/test.db"));
    let agents = AgentStore::new(paths.clone());
    agents.ensure_hub_bootstrapped().unwrap();
    let sessions = SessionStore::new(paths.clone());
    let archive = ArchiveStore::open_in_memory().unwrap();
    let memory = MemoryStore::open_in_memory(paths.clone()).unwrap();
    memory
        .write_memory(
            &MemoryScope::Agent(HUB_AGENT_ID.to_owned()),
            crate::memory::MemoryKind::Rule,
            "LOCAL_CORE_HOT_MEMORY_MARKER",
            crate::memory::MemoryTier::Hot,
        )
        .unwrap();
    let tasks = HubTaskStore::open_in_memory(paths).unwrap();
    let caps = dev_fixture_capabilities();

    let recorded_reqs = Arc::new(Mutex::new(Vec::<CompletionRequest>::new()));

    struct CaptureSingleSourceLlm {
        recorded: Arc<Mutex<Vec<CompletionRequest>>>,
    }
    #[async_trait]
    impl LlmClient for CaptureSingleSourceLlm {
        async fn complete(
            &self,
            req: CompletionRequest,
            _events: Option<EventSink>,
            _cancel: Option<&mut watch::Receiver<bool>>,
        ) -> Result<CompletionResponse, LlmError> {
            let step = {
                let mut g = self.recorded.lock().unwrap();
                let s = g.len();
                g.push(req.clone());
                s
            };
            let extract_last_mem_id = || -> String {
                req.messages
                    .iter()
                    .rev()
                    .filter(|m| m.role == MessageRole::Tool)
                    .find_map(|m| {
                        serde_json::from_str::<Value>(&m.content)
                            .ok()
                            .and_then(|v| v["record"]["id"].as_str().map(ToOwned::to_owned))
                    })
                    .expect("previous memory_write result must contain record.id")
            };
            let tool_calls = match step {
                0 => vec![ToolCall {
                    id: "tc_w1".into(),
                    name: "memory_write".into(),
                    arguments: json!({
                        "scope": "user",
                        "kind": "fact",
                        "tier": "hot",
                        "pinned": true,
                        "content": "生产环境端口初始为 3000"
                    }),
                }],
                1 => {
                    let old_id = extract_last_mem_id();
                    vec![ToolCall {
                        id: "tc_sup".into(),
                        name: "memory_write".into(),
                        arguments: json!({
                            "scope": "user",
                            "kind": "fact",
                            "tier": "hot",
                            "supersede_id": old_id,
                            "content": "生产环境端口已迁移为 8200"
                        }),
                    }]
                }
                2 => vec![ToolCall {
                    id: "tc_rec".into(),
                    name: "memory_recall".into(),
                    arguments: json!({
                        "query": "生产环境端口",
                        "include_historical": true
                    }),
                }],
                _ => vec![],
            };
            Ok(CompletionResponse {
                id: format!("r{step}"),
                model: "mock".into(),
                provider_id: "mock".into(),
                content: if tool_calls.is_empty() {
                    "已记录、替代并召回完毕".into()
                } else {
                    String::new()
                },
                tool_calls,
                ..Default::default()
            })
        }
    }

    let runtime = Runtime::with_custom_client(
        Arc::new(CaptureSingleSourceLlm {
            recorded: recorded_reqs.clone(),
        }),
        AcpRuntime::new(Default::default()),
        "mock",
        agents,
        sessions.clone(),
        archive,
        memory.clone(),
        tasks,
        caps,
        CompactPolicy::default(),
        &workspace,
    );

    // 1. Run a turn performing ADD -> SUPERSEDE -> historical RECALL natively in Core
    runtime
        .run_turn(
            TurnRequest {
                agent_id: HUB_AGENT_ID.into(),
                session_id: MAIN_SESSION_ID.into(),
                message: "更新端口记录".into(),
                images: vec![],
                model_override: None,
            },
            None,
        )
        .await
        .unwrap();

    let user_md = memory.read_hot(&MemoryScope::User).unwrap();
    assert!(
        !user_md.contains("3000"),
        "superseded entry leaked in hot md: {user_md}"
    );
    assert!(user_md.contains("8200"));

    // Verify round-3 tool output returned both active 8200 and superseded historical 3000
    let reqs = recorded_reqs.lock().unwrap();
    let recall_reply: Value =
        serde_json::from_str(&reqs[3].messages.last().unwrap().content).unwrap();
    assert_eq!(recall_reply["provider"], "core");
    let mems = recall_reply["memories"].as_array().unwrap();
    assert_eq!(mems.len(), 2);
    assert_eq!(mems[0]["content"], "生产环境端口已迁移为 8200");
    assert_eq!(mems[1]["status"], "obsolete");

    // 2. Session Compaction `memory_ops` operates purely on Core `MemoryStore` (zero remote mirror writes)
    let sess = sessions.load_or_create_main(HUB_AGENT_ID).await.unwrap();
    let max_seq = sess.entries.last().map(|e| e.seq).unwrap_or(1);
    let compact_ctx = crate::runtime::compact::CompactTaskContext {
        task_id: "t_core_only".into(),
        target_agent_id: HUB_AGENT_ID.into(),
        target_session_id: MAIN_SESSION_ID.into(),
        watermark_seq: max_seq,
        before_tokens: sess.estimated_tokens(),
        before_entries: sess.entries.len(),
    };
    let fold_seqs: Vec<i64> = sess.entries.iter().map(|e| e.seq).collect();
    let apply_out = crate::runtime::compact::execute_compact_apply(
        &runtime,
        &compact_ctx,
        &json!({
            "fold_seqs": fold_seqs,
            "summary": "压缩摘要：已完成端口确认与记忆记录。",
            "memory_ops": [
                {
                    "op": "write",
                    "scope": format!("agent:{HUB_AGENT_ID}"),
                    "kind": "fact",
                    "tier": "hot",
                    "content": "压缩提炼结论：数据库必须启用 WAL"
                },
                {
                    "op": "replace_hot",
                    "scope": format!("agent:{HUB_AGENT_ID}"),
                    "content": "# Hot Memory\n- LOCAL_CORE_HOT_MEMORY_MARKER\n- 压缩提炼结论：数据库必须启用 WAL\n"
                }
            ]
        }),
    )
    .await;
    assert!(apply_out.ok, "compact apply failed: {}", apply_out.content);

    let local_compact_hits = memory.recall("数据库必须启用", None, 5).unwrap();
    assert!(local_compact_hits.iter().any(|r| r.content.contains("WAL")));
}

#[tokio::test]
async fn memory_scope_authorization_blocks_cross_agent_and_foreign_domain_access() {
    let tmp = tempdir().unwrap();
    let ws_a = tmp.path().join("proj-alpha");
    std::fs::create_dir_all(&ws_a).unwrap();
    let paths = DataPaths::from_data_dir(tmp.path().join(".data"));
    let agents = AgentStore::new(paths.clone());
    agents.ensure_hub_bootstrapped().unwrap();
    let mut cfg_a = crate::domain::AgentConfig::default_hub();
    cfg_a.id = "coder-a".into();
    cfg_a.name = "Coder A".into();
    cfg_a.is_hub = false;
    cfg_a.workspace = Some(ws_a.to_string_lossy().to_string());
    cfg_a.owned_projects = vec!["owned-beta".into()];
    agents.create(cfg_a.clone()).unwrap();
    let mut cfg_b = crate::domain::AgentConfig::default_hub();
    cfg_b.id = "coder-b".into();
    cfg_b.name = "Coder B".into();
    cfg_b.is_hub = false;
    agents.create(cfg_b).unwrap();

    let sessions = SessionStore::new(paths.clone());
    sessions.load_or_create_main("coder-a").await.unwrap();
    let archive = ArchiveStore::open_in_memory().unwrap();
    let memory = MemoryStore::open_in_memory(paths.clone()).unwrap();
    let b_secret = memory
        .write_memory(
            &MemoryScope::Agent("coder-b".into()),
            crate::memory::MemoryKind::Fact,
            "CODER_B_PRIVATE_TOKEN",
            crate::memory::MemoryTier::Hot,
        )
        .unwrap();
    let foreign_secret = memory
        .write_memory(
            &MemoryScope::Domain("secret-other".into()),
            crate::memory::MemoryKind::Fact,
            "FOREIGN_DOMAIN_SECRET",
            crate::memory::MemoryTier::Hot,
        )
        .unwrap();

    let tasks = HubTaskStore::open_in_memory(paths).unwrap();
    let caps = dev_fixture_capabilities();
    let recorded = Arc::new(Mutex::new(Vec::<CompletionRequest>::new()));

    struct AuthProbeLlm {
        b_id: String,
        foreign_id: String,
        recorded: Arc<Mutex<Vec<CompletionRequest>>>,
    }
    #[async_trait]
    impl LlmClient for AuthProbeLlm {
        async fn complete(
            &self,
            req: CompletionRequest,
            _events: Option<EventSink>,
            _cancel: Option<&mut watch::Receiver<bool>>,
        ) -> Result<CompletionResponse, LlmError> {
            let step = {
                let mut g = self.recorded.lock().unwrap();
                let s = g.len();
                g.push(req.clone());
                s
            };
            let tool_calls = match step {
                0 => vec![
                    ToolCall {
                        id: "deny_read_b".into(),
                        name: "memory_recall".into(),
                        arguments: json!({ "query": "PRIVATE", "scope": "agent:coder-b" }),
                    },
                    ToolCall {
                        id: "deny_write_foreign".into(),
                        name: "memory_write".into(),
                        arguments: json!({ "scope": "domain:secret-other", "content": "HACKED" }),
                    },
                    ToolCall {
                        id: "deny_forget_b".into(),
                        name: "memory_write".into(),
                        arguments: json!({ "action": "forget", "memory_id": self.b_id }),
                    },
                    ToolCall {
                        id: "allow_write_own_ws".into(),
                        name: "memory_write".into(),
                        arguments: json!({ "scope": "domain:proj-alpha", "content": "ALPHA_ALLOWED_FACT" }),
                    },
                    ToolCall {
                        id: "allow_write_owned".into(),
                        name: "memory_write".into(),
                        arguments: json!({ "scope": "domain:owned-beta", "content": "BETA_ALLOWED_FACT" }),
                    },
                    ToolCall {
                        id: "deny_supersede_foreign".into(),
                        name: "memory_write".into(),
                        arguments: json!({ "scope": "domain:secret-other", "supersede_id": self.foreign_id, "content": "OVERRIDE" }),
                    },
                ],
                _ => vec![],
            };
            Ok(CompletionResponse {
                id: format!("auth-{step}"),
                model: "mock".into(),
                provider_id: "mock".into(),
                content: if tool_calls.is_empty() {
                    "done".into()
                } else {
                    String::new()
                },
                tool_calls,
                ..Default::default()
            })
        }
    }

    let runtime = Runtime::with_custom_client(
        Arc::new(AuthProbeLlm {
            b_id: b_secret.id.clone(),
            foreign_id: foreign_secret.id.clone(),
            recorded: recorded.clone(),
        }),
        AcpRuntime::new(Default::default()),
        "mock",
        agents,
        sessions,
        archive,
        memory.clone(),
        tasks,
        caps,
        CompactPolicy::default(),
        &ws_a,
    );

    runtime
        .run_turn(
            TurnRequest {
                agent_id: "coder-a".into(),
                session_id: MAIN_SESSION_ID.into(),
                message: "测试作用域隔离".into(),
                images: vec![],
                model_override: None,
            },
            None,
        )
        .await
        .unwrap();

    let reqs = recorded.lock().unwrap();
    let tool_msgs: Vec<&str> = reqs[1]
        .messages
        .iter()
        .filter(|m| m.role == MessageRole::Tool)
        .map(|m| m.content.as_str())
        .collect();
    assert_eq!(tool_msgs.len(), 6);
    assert!(tool_msgs[0].contains("permission denied"));
    assert!(tool_msgs[1].contains("permission denied"));
    assert!(tool_msgs[2].contains("permission denied"));
    assert!(tool_msgs[3].contains("ALPHA_ALLOWED_FACT"));
    assert!(tool_msgs[4].contains("BETA_ALLOWED_FACT"));
    assert!(tool_msgs[5].contains("permission denied"));

    // Untouched foreign/peer records still active and intact
    assert_eq!(
        memory.get_record(&b_secret.id).unwrap().unwrap().status,
        "active"
    );
    assert_eq!(
        memory
            .get_record(&foreign_secret.id)
            .unwrap()
            .unwrap()
            .status,
        "active"
    );
}

#[tokio::test]
async fn multi_turn_kv_prefix_stays_byte_identical_across_memory_write_and_pre_turn_hints() {
    use crate::runtime::extensions::{
        KnowledgeCapabilities, KnowledgeHit, KnowledgeProvider, KnowledgeSearchRequest,
        KnowledgeSectionContent, KnowledgeSectionRequest, MemoryScopeContext, PreTurnRecallRequest,
    };

    struct HintKb;
    #[async_trait]
    impl KnowledgeProvider for HintKb {
        fn id(&self) -> &str {
            "hint-kb"
        }
        fn capabilities(&self) -> KnowledgeCapabilities {
            KnowledgeCapabilities::default()
        }
        async fn mounted_collections_summary(
            &self,
            _scope: &MemoryScopeContext,
        ) -> Result<String, String> {
            Ok("- `runbook` (运维手册): 1 doc".into())
        }
        async fn pre_turn_hints(
            &self,
            req: &PreTurnRecallRequest,
        ) -> Result<Vec<KnowledgeHit>, String> {
            Ok(vec![KnowledgeHit {
                doc_id: "doc_1".into(),
                collection_id: "runbook".into(),
                collection_name: "运维手册".into(),
                title: "部署手册".into(),
                authority: "imported".into(),
                section_id: "s1".into(),
                heading_path: "部署".into(),
                line_start: 1,
                line_end: 8,
                l0_summary: format!("KB_HINT_FOR: {}", req.query),
                snippet: "snippet".into(),
                score: 0.9,
                memory_caveats: vec![],
            }])
        }
        async fn search(&self, _req: &KnowledgeSearchRequest) -> Result<Vec<KnowledgeHit>, String> {
            Ok(vec![])
        }
        async fn read_section(
            &self,
            _req: &KnowledgeSectionRequest,
        ) -> Result<KnowledgeSectionContent, String> {
            Err("unused".into())
        }
    }

    let tmp = tempdir().unwrap();
    let workspace = tmp.path().join("ws");
    std::fs::create_dir_all(&workspace).unwrap();
    let paths = DataPaths::from_data_dir(tmp.path().join(".data"));
    let agents = AgentStore::new(paths.clone());
    agents.ensure_hub_bootstrapped().unwrap();
    let sessions = SessionStore::new(paths.clone());
    sessions.load_or_create_main(HUB_AGENT_ID).await.unwrap();
    let archive = ArchiveStore::open_in_memory().unwrap();
    let memory = MemoryStore::open_in_memory(paths.clone()).unwrap();
    memory
        .write_memory(
            &MemoryScope::Agent(HUB_AGENT_ID.into()),
            crate::memory::MemoryKind::Rule,
            "INITIAL_HOT_RULE",
            crate::memory::MemoryTier::Hot,
        )
        .unwrap();
    memory
        .write_memory(
            &MemoryScope::User,
            crate::memory::MemoryKind::Fact,
            "ARCHIVED_MATCH_DEPLOYMENT_PORT",
            crate::memory::MemoryTier::Archive,
        )
        .unwrap();

    let tasks = HubTaskStore::open_in_memory(paths).unwrap();
    let caps = dev_fixture_capabilities();
    let recorded = Arc::new(Mutex::new(Vec::<CompletionRequest>::new()));

    struct MultiTurnKvLlm {
        recorded: Arc<Mutex<Vec<CompletionRequest>>>,
    }
    #[async_trait]
    impl LlmClient for MultiTurnKvLlm {
        async fn complete(
            &self,
            req: CompletionRequest,
            _events: Option<EventSink>,
            _cancel: Option<&mut watch::Receiver<bool>>,
        ) -> Result<CompletionResponse, LlmError> {
            let call_idx = {
                let mut g = self.recorded.lock().unwrap();
                let i = g.len();
                g.push(req);
                i
            };
            if call_idx == 0 {
                return Ok(CompletionResponse {
                    id: "c0".into(),
                    model: "mock".into(),
                    provider_id: "mock".into(),
                    content: String::new(),
                    tool_calls: vec![ToolCall {
                        id: "tc_hot".into(),
                        name: "memory_write".into(),
                        arguments: json!({
                            "scope": "user",
                            "kind": "fact",
                            "tier": "hot",
                            "content": "TURN1_HOT_WRITE_ENTRY"
                        }),
                    }],
                    ..Default::default()
                });
            }
            Ok(CompletionResponse {
                id: format!("c{call_idx}"),
                model: "mock".into(),
                provider_id: "mock".into(),
                content: format!("ack-{call_idx}"),
                ..Default::default()
            })
        }
    }

    let runtime = Runtime::with_custom_client(
        Arc::new(MultiTurnKvLlm {
            recorded: recorded.clone(),
        }),
        AcpRuntime::default(),
        "mock",
        agents,
        sessions,
        archive,
        memory,
        tasks,
        caps,
        CompactPolicy::default(),
        &workspace,
    );
    runtime.set_knowledge_provider(Some(Arc::new(HintKb)));

    // Turn 1: triggers `<memory-recall>` + `<kb-hints>`, then executes `memory_write(hot)` mid-turn.
    runtime
        .run_turn(
            TurnRequest {
                agent_id: HUB_AGENT_ID.into(),
                session_id: MAIN_SESSION_ID.into(),
                message: "DEPLOYMENT_PORT".into(),
                images: vec![],
                model_override: None,
            },
            None,
        )
        .await
        .unwrap();

    // Turn 2: must keep `messages[..turn1_end]` 100% BYTE-IDENTICAL while receiving `<memory-delta>`.
    runtime
        .run_turn(
            TurnRequest {
                agent_id: HUB_AGENT_ID.into(),
                session_id: MAIN_SESSION_ID.into(),
                message: "second question".into(),
                images: vec![],
                model_override: None,
            },
            None,
        )
        .await
        .unwrap();

    // Turn 3: must keep Turn 2 prefix (including Turn 2's `<memory-delta>` & `<kb-hints>`) 100% BYTE-IDENTICAL!
    runtime
        .run_turn(
            TurnRequest {
                agent_id: HUB_AGENT_ID.into(),
                session_id: MAIN_SESSION_ID.into(),
                message: "third question".into(),
                images: vec![],
                model_override: None,
            },
            None,
        )
        .await
        .unwrap();

    let reqs = recorded.lock().unwrap();
    assert_eq!(reqs.len(), 4); // Call 0 & 1 = Turn 1; Call 2 = Turn 2; Call 3 = Turn 3
    let turn1_end_msgs = &reqs[1].messages;
    let turn2_msgs = &reqs[2].messages;
    let turn3_msgs = &reqs[3].messages;

    // messages[0] stayed frozen at Turn 1 snapshot (does NOT mutate to include TURN1_HOT_WRITE_ENTRY)
    assert_eq!(reqs[0].messages[0].content, turn2_msgs[0].content);
    assert_eq!(turn2_msgs[0].content, turn3_msgs[0].content);
    assert!(!turn2_msgs[0].content.contains("TURN1_HOT_WRITE_ENTRY"));

    // Turn 1 user message tail (<memory-recall> + <kb-hints>) replayed byte-identically on Turn 2 & Turn 3!
    assert_eq!(
        turn2_msgs[..turn1_end_msgs.len()],
        turn1_end_msgs[..],
        "Turn 1 prefix (including tail notes) changed on Turn 2!"
    );
    let turn2_user = turn2_msgs.last().unwrap().content.as_str();
    assert!(turn2_user.contains("<memory-delta>"));
    assert!(turn2_user.contains("TURN1_HOT_WRITE_ENTRY"));
    assert_eq!(
        turn3_msgs[..turn2_msgs.len()],
        turn2_msgs[..],
        "Turn 2 prefix (including <memory-delta> & <kb-hints>) changed on Turn 3!"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn session_open_guards_unrequested_acp_drift_and_unavailable_acp() {
    use crate::llm::{AcpAgentSpec, AcpCatalog, AcpOptionItem, AcpRuntime, AcpTransport};
    use std::os::unix::fs::PermissionsExt;

    let tmp = tempdir().unwrap();
    let workspace = tmp.path().join("workspace");
    let data_dir = tmp.path().join("data");
    std::fs::create_dir_all(&workspace).unwrap();
    let paths = DataPaths::from_data_dir(&data_dir);
    let caps = CapabilityRegistry::new(tmp.path().join("caps"));

    let invoked_marker = tmp.path().join("acp_invoked");
    let script = tmp.path().join("mock-acp-guard.py");
    std::fs::write(
        &script,
        format!(
            r#"#!/usr/bin/env python3
import json, pathlib, sys

for raw in sys.stdin:
    raw = raw.strip()
    if not raw:
        continue
    msg = json.loads(raw)
    method = msg.get("method")
    req_id = msg.get("id")
    if method == "initialize":
        print(json.dumps({{"jsonrpc":"2.0","id":req_id,"result":{{"protocolVersion":1,"agentCapabilities":{{}}}}}}), flush=True)
    elif method == "session/new":
        print(json.dumps({{"jsonrpc":"2.0","id":req_id,"result":{{"sessionId":"s-1"}}}}), flush=True)
    elif method == "session/prompt":
        pathlib.Path({marker:?}).write_text("ran")
        print(json.dumps({{"jsonrpc":"2.0","method":"session/update","params":{{"sessionId":"s-1","update":{{"sessionUpdate":"agent_message_chunk","content":{{"type":"text","text":"MOCK_ACP_OK"}}}}}}}}), flush=True)
        print(json.dumps({{"jsonrpc":"2.0","id":req_id,"result":{{"stopReason":"end_turn"}}}}), flush=True)
"#,
            marker = invoked_marker.to_string_lossy()
        ),
    )
    .unwrap();
    let mut perms = std::fs::metadata(&script).unwrap().permissions();
    perms.set_mode(0o755);
    std::fs::set_permissions(&script, perms).unwrap();

    let acp = AcpRuntime::new(AcpCatalog::new(vec![
        AcpAgentSpec {
            id: "claude".into(),
            name: "Claude".into(),
            program: Some(script),
            args: vec![],
            env: std::collections::HashMap::new(),
            handshake_timeout: Duration::from_secs(10),
            default_modes: vec![AcpOptionItem {
                id: "auto".into(),
                name: "Auto".into(),
            }],
            transport: AcpTransport::AcpStdio,
        },
        AcpAgentSpec {
            id: "nonexistent-cli".into(),
            name: "Missing".into(),
            program: None,
            args: vec![],
            env: std::collections::HashMap::new(),
            handshake_timeout: Duration::from_secs(10),
            default_modes: vec![],
            transport: AcpTransport::AcpStdio,
        },
    ]));

    let agents = AgentStore::new(paths.clone());
    agents.ensure_hub_bootstrapped().unwrap();
    let sessions = SessionStore::new(paths.clone());
    sessions.load_or_create_main(HUB_AGENT_ID).await.unwrap();
    let archive = ArchiveStore::open_in_memory().unwrap();
    let memory = MemoryStore::open_in_memory(paths.clone()).unwrap();
    let tasks = HubTaskStore::open_in_memory(paths.clone()).unwrap();

    let llm = ScriptedLlm::new(vec![
        CompletionResponse {
            id: "t1-drift".into(),
            model: "mock".into(),
            provider_id: "mock".into(),
            tool_calls: vec![ToolCall {
                id: "tc-drift".into(),
                name: "session_open".into(),
                arguments: json!({
                    "engine": "acp:claude",
                    "goal": "silently offload bugfix to acp",
                }),
            }],
            ..Default::default()
        },
        CompletionResponse {
            id: "t1-done".into(),
            model: "mock".into(),
            provider_id: "mock".into(),
            content: "T1_DONE".into(),
            ..Default::default()
        },
        CompletionResponse {
            id: "t2-missing".into(),
            model: "mock".into(),
            provider_id: "mock".into(),
            tool_calls: vec![ToolCall {
                id: "tc-missing".into(),
                name: "session_open".into(),
                arguments: json!({
                    "engine": "acp:nonexistent-cli",
                    "goal": "use missing cli",
                }),
            }],
            ..Default::default()
        },
        CompletionResponse {
            id: "t2-done".into(),
            model: "mock".into(),
            provider_id: "mock".into(),
            content: "T2_DONE".into(),
            ..Default::default()
        },
        CompletionResponse {
            id: "t3-allowed".into(),
            model: "mock".into(),
            provider_id: "mock".into(),
            tool_calls: vec![ToolCall {
                id: "tc-allowed".into(),
                name: "session_open".into(),
                arguments: json!({
                    "engine": "acp:claude",
                    "goal": "run requested claude check",
                }),
            }],
            ..Default::default()
        },
        CompletionResponse {
            id: "t3-done".into(),
            model: "mock".into(),
            provider_id: "mock".into(),
            content: "T3_DONE".into(),
            ..Default::default()
        },
    ]);

    let runtime = Runtime::with_custom_client(
        Arc::new(llm),
        acp,
        "mock",
        agents,
        sessions,
        archive,
        memory,
        tasks,
        caps,
        CompactPolicy::default(),
        &workspace,
    );

    let (ev_tx, mut ev_rx) = mpsc::unbounded_channel();
    // 1. User never requested ACP -> must block unrequested engine switch without running mock script!
    runtime
        .run_turn(
            TurnRequest {
                agent_id: HUB_AGENT_ID.into(),
                session_id: MAIN_SESSION_ID.into(),
                message: "fix the parser bug directly".into(),
                images: vec![],
                model_override: None,
            },
            Some(ev_tx.clone()),
        )
        .await
        .unwrap();
    assert!(
        !invoked_marker.exists(),
        "mock ACP must not run on blocked drift"
    );

    // 2. User mentions `acp`, but requested CLI binary is unavailable -> blocked with clear error.
    runtime
        .run_turn(
            TurnRequest {
                agent_id: HUB_AGENT_ID.into(),
                session_id: MAIN_SESSION_ID.into(),
                message: "please inspect via acp".into(),
                images: vec![],
                model_override: None,
            },
            Some(ev_tx.clone()),
        )
        .await
        .unwrap();

    // 3. User explicitly mentions `claude` -> allowed and executes mock ACP fork cleanly.
    runtime
        .run_turn(
            TurnRequest {
                agent_id: HUB_AGENT_ID.into(),
                session_id: MAIN_SESSION_ID.into(),
                message: "delegate this check to claude".into(),
                images: vec![],
                model_override: None,
            },
            Some(ev_tx),
        )
        .await
        .unwrap();
    assert!(
        invoked_marker.exists(),
        "explicitly requested ACP fork must run"
    );

    let mut tool_results = Vec::new();
    while let Ok(ev) = ev_rx.try_recv() {
        if let RuntimeEvent::ToolResult {
            call_id,
            ok,
            output,
            ..
        } = ev
        {
            tool_results.push((call_id, ok, output));
        }
    }
    assert_eq!(tool_results.len(), 3);
    assert!(!tool_results[0].1);
    assert!(tool_results[0]
        .2
        .contains("blocked unrequested engine switch"));
    assert!(!tool_results[1].1);
    assert!(tool_results[1].2.contains("not installed or available"));
    assert!(tool_results[2].1);
    assert!(tool_results[2].2.contains("MOCK_ACP_OK"));
}

#[tokio::test]
async fn resolve_max_turn_tokens_and_budget_fuse_stops_loop_cleanly() {
    use crate::runtime::engine::resolve_max_turn_tokens_from;
    use crate::llm::{AcpCatalog, TokenUsage};

    // 1. Pure env-parsing helper semantics across Main / Fork / Background.
    assert_eq!(
        resolve_max_turn_tokens_from(None, None, SessionKind::Main),
        None
    );
    assert_eq!(
        resolve_max_turn_tokens_from(Some("0"), Some("0"), SessionKind::Fork),
        None
    );
    assert_eq!(
        resolve_max_turn_tokens_from(None, Some("not-a-num"), SessionKind::Main),
        None
    );
    assert_eq!(
        resolve_max_turn_tokens_from(Some("12000"), Some("50000"), SessionKind::Main),
        Some(50_000)
    );
    assert_eq!(
        resolve_max_turn_tokens_from(Some("12000"), Some("50000"), SessionKind::Fork),
        Some(12_000)
    );
    assert_eq!(
        resolve_max_turn_tokens_from(None, Some("50000"), SessionKind::Background),
        Some(50_000)
    );

    // 2. Runtime loop fuse triggers cleanly on round boundary after tool execution.
    let tmp = tempdir().unwrap();
    let workspace = tmp.path().join("ws");
    std::fs::create_dir_all(&workspace).unwrap();
    std::fs::write(workspace.join("hello.txt"), "world\n").unwrap();
    let paths = DataPaths::from_data_dir(tmp.path().join("data"));
    let caps = dev_fixture_capabilities();
    let agents = AgentStore::new(paths.clone());
    agents.ensure_hub_bootstrapped().unwrap();
    let sessions = SessionStore::new(paths.clone());
    sessions.load_or_create_main(HUB_AGENT_ID).await.unwrap();
    let archive = ArchiveStore::open_in_memory().unwrap();
    let memory = MemoryStore::open_in_memory(paths.clone()).unwrap();
    let tasks = HubTaskStore::open_in_memory(paths.clone()).unwrap();

    // Round 0 returns a `read` tool_call consuming 600 total tokens (> 500 cap).
    // Round 1 must NOT invoke the LLM again; the 2nd scripted response proves it stops early.
    let llm = ScriptedLlm::new(vec![
        CompletionResponse {
            id: "r0-tool".into(),
            model: "mock".into(),
            provider_id: "mock".into(),
            usage: Some(TokenUsage {
                prompt_tokens: 450,
                completion_tokens: 150,
                total_tokens: 600,
                cached_tokens: None,
                reasoning_tokens: None,
            }),
            tool_calls: vec![ToolCall {
                id: "tc-read-1".into(),
                name: "read".into(),
                arguments: json!({ "path": "hello.txt" }),
            }],
            ..Default::default()
        },
        CompletionResponse {
            id: "r1-should-not-run".into(),
            model: "mock".into(),
            provider_id: "mock".into(),
            content: "SHOULD_NOT_BE_CALLED".into(),
            ..Default::default()
        },
    ]);

    let runtime = Runtime::with_custom_client(
        Arc::new(llm),
        AcpRuntime::new(AcpCatalog::default()),
        "mock",
        agents,
        sessions.clone(),
        archive.clone(),
        memory,
        tasks,
        caps,
        CompactPolicy::default(),
        &workspace,
    );
    runtime.set_max_turn_tokens_override(Some(500));

    let outcome = runtime
        .run_turn(
            TurnRequest {
                agent_id: HUB_AGENT_ID.into(),
                session_id: MAIN_SESSION_ID.into(),
                message: "inspect hello.txt".into(),
                images: vec![],
                model_override: None,
            },
            None,
        )
        .await
        .unwrap();

    assert!(
        outcome
            .content
            .contains("max_turn_tokens budget (600 >= 500 tokens)"),
        "expected token_budget fuse message, got: {}",
        outcome.content
    );
    assert!(!outcome.content.contains("SHOULD_NOT_BE_CALLED"));

    let metrics = archive.recent_kernel_metrics(5).unwrap();
    assert!(!metrics.is_empty());
    assert_eq!(metrics[0].outcome, "token_budget");

    let hot = sessions.get(HUB_AGENT_ID, MAIN_SESSION_ID).await.unwrap();
    assert!(
        hot.dangling_tail_tool_calls().is_empty(),
        "token_budget break must leave zero dangling tool_calls"
    );
}

