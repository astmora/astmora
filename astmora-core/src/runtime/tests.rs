use std::{
    collections::VecDeque,
    path::PathBuf,
    sync::{Arc, Mutex},
    time::Duration,
};

use async_trait::async_trait;
use chrono::Utc;
use serde_json::{json, Value};
use tempfile::tempdir;
use tokio::sync::{mpsc, watch, Notify};

use crate::{
    capability::CapabilityRegistry,
    domain::{
        AgentStore, ArchiveStore, CreateCompactTaskRequest, CreateScheduleRequest, DataPaths,
        DelayUnit, HotSession, HubTaskKind, HubTaskStatus, HubTaskStore, NewHistoryEntry,
        ScheduleDelay, ScheduleStatus, ScheduleTarget, SessionEngine, SessionEntry, SessionKind,
        SessionStatus, SessionStore, TriggerMode, HUB_AGENT_ID, MAIN_SESSION_ID,
    },
    llm::{
        AcpRuntime, CompletionRequest, CompletionResponse, EventSink, LlmClient, LlmError,
        LlmStreamEvent, MessageRole, ToolCall,
    },
    memory::{MemoryScope, MemoryStore},
};

use super::{
    CompactPolicy, ForkRunStatus, RemoteAcpExecutor, RemoteWorkspaceExecutor, Runtime,
    RuntimeEvent, ToolContext, ToolExecutionOutput, TurnRequest, SESSION_COMPACT_CAPABILITY_ID,
};

fn dev_fixture_capabilities() -> CapabilityRegistry {
    static FIXTURE_CAPS_DIR: std::sync::OnceLock<tempfile::TempDir> = std::sync::OnceLock::new();
    let dir = FIXTURE_CAPS_DIR.get_or_init(|| {
        let tmp = tempfile::tempdir().unwrap();
        let cap_root = tmp.path();

        let coding_dir = cap_root.join("plugins/coding");
        std::fs::create_dir_all(&coding_dir).unwrap();
        std::fs::write(
            coding_dir.join("PLUGIN.yaml"),
            "schema_version: 2\nid: coding\nname: Coding\nversion: \"1.0.0\"\ncategory: engineering\nrequired_tools: [read, write, edit, apply_patch, bash]\n",
        )
        .unwrap();
        std::fs::write(
            coding_dir.join("SKILL.md"),
            "---\nname: coding\ndescription: Coding capability fixture\n---\nCoding fixture for runtime tests.\n",
        )
        .unwrap();

        let research_dir = cap_root.join("plugins/research");
        std::fs::create_dir_all(&research_dir).unwrap();
        std::fs::write(
            research_dir.join("PLUGIN.yaml"),
            "schema_version: 2\nid: research\nname: Research\nversion: \"1.0.0\"\ncategory: data\nrequired_tools: [read, bash]\n",
        )
        .unwrap();
        std::fs::write(
            research_dir.join("SKILL.md"),
            "---\nname: research\ndescription: Research capability fixture\n---\nResearch fixture for runtime tests.\n",
        )
        .unwrap();

        for sid in [
            "product-spec",
            "arch-plan",
            "code-lookup",
            "feature-dev",
            "ui-craft",
            "fix-bug",
            "refactor",
            "test-verify",
            "webapp-qa",
            "brief-compare",
            "web-search-deep",
        ] {
            let pdir = cap_root.join("plugins").join(sid);
            std::fs::create_dir_all(&pdir).unwrap();
            std::fs::write(
                pdir.join("SKILL.md"),
                format!(
                    "---\nname: {sid}\ndescription: Test fixture skill {sid}\nallowed-tools: read, write, edit, apply_patch, bash\n---\n\nFollow engineering best practices for {sid}.\n"
                ),
            )
            .unwrap();
        }

        let bp_dir = cap_root.join("blueprints");
        std::fs::create_dir_all(&bp_dir).unwrap();
        std::fs::write(
            bp_dir.join("software-lead.yaml"),
            "id: software-lead\nname: 软件项目负责人\nversion: \"1.1.0\"\ncategory: engineering\ndefault_engine: api\npermission_mode: workspace_write\nplugins:\n  - coding\n  - research\n  - brief-compare\n  - web-search-deep\ntrigger: event_only\n",
        )
        .unwrap();
        std::fs::write(
            bp_dir.join("frontend-designer.yaml"),
            "id: frontend-designer\nname: 前端体验与界面设计师\nversion: \"1.0.0\"\ncategory: engineering\ndefault_engine: api\npermission_mode: workspace_write\nplugins:\n  - product-spec\n  - ui-craft\n  - feature-dev\n  - webapp-qa\n  - brief-compare\ntrigger: event_only\n",
        )
        .unwrap();

        tmp
    });
    CapabilityRegistry::new(dir.path())
}

struct ScriptedLlm {
    responses: Mutex<VecDeque<CompletionResponse>>,
}

impl ScriptedLlm {
    fn new(responses: Vec<CompletionResponse>) -> Self {
        Self {
            responses: Mutex::new(responses.into()),
        }
    }
}

#[async_trait]
impl LlmClient for ScriptedLlm {
    async fn complete(
        &self,
        req: CompletionRequest,
        events: Option<EventSink>,
        _cancel: Option<&mut watch::Receiver<bool>>,
    ) -> Result<CompletionResponse, LlmError> {
        let resp = self
            .responses
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or_else(|| CompletionResponse {
                id: "fallback".into(),
                model: req.model.clone(),
                provider_id: "mock".into(),
                content: "done".into(),
                ..Default::default()
            });
        if let Some(tx) = events {
            if !resp.content.is_empty() {
                let _ = tx.send(LlmStreamEvent::ContentDelta(resp.content.clone()));
            }
        }
        Ok(resp)
    }
}

/// Dual-lane mock LLM separating main-session replies from compact-worker calls,
/// with a barrier so tests can prove the main session stays 100% non-blocking mid-compaction.
struct CompactAwareMockLlm {
    compact_entered: Arc<Notify>,
    allow_compact_finish: Arc<Notify>,
    saw_compact_pack_prompt: Arc<Mutex<bool>>,
    compact_step: Arc<Mutex<usize>>,
}

#[async_trait]
impl LlmClient for CompactAwareMockLlm {
    async fn complete(
        &self,
        req: CompletionRequest,
        events: Option<EventSink>,
        _cancel: Option<&mut watch::Receiver<bool>>,
    ) -> Result<CompletionResponse, LlmError> {
        let sid = req.window_id.clone().unwrap_or_default();
        if sid.starts_with("compact-") {
            let sys = req
                .messages
                .first()
                .map(|m| m.content.as_str())
                .unwrap_or("");
            if sys.contains("context-compactor") && sys.contains("session_compact_apply") {
                *self.saw_compact_pack_prompt.lock().unwrap() = true;
            }

            let step = {
                let mut guard = self.compact_step.lock().unwrap();
                let cur = *guard;
                *guard += 1;
                cur
            };

            if step == 0 {
                self.compact_entered.notify_one();
                self.allow_compact_finish.notified().await;
                return Ok(CompletionResponse {
                    id: "cmp-1".into(),
                    model: req.model,
                    provider_id: "mock".into(),
                    content: String::new(),
                    tool_calls: vec![ToolCall {
                        id: "sc1".into(),
                        name: "session_compact_inspect".into(),
                        arguments: json!({}),
                    }],
                    ..Default::default()
                });
            }

            let inspect_val: Value = req
                .messages
                .iter()
                .rev()
                .find(|m| m.role == MessageRole::Tool)
                .and_then(|m| serde_json::from_str(&m.content).ok())
                .unwrap_or_else(|| json!({}));
            let entries = inspect_val["entries"]
                .as_array()
                .cloned()
                .unwrap_or_default();
            let mut evict = Vec::new();
            let mut fold = Vec::new();
            for e in entries {
                let seq = e["seq"].as_i64().unwrap_or(0);
                let content = e["content"].as_str().unwrap_or("");
                if content.contains("废弃方案") || content.contains("取消") {
                    evict.push(seq);
                } else {
                    fold.push(seq);
                }
            }
            return Ok(CompletionResponse {
                id: "cmp-2".into(),
                model: req.model,
                provider_id: "mock".into(),
                content: String::new(),
                tool_calls: vec![ToolCall {
                    id: "sc2".into(),
                    name: "session_compact_apply".into(),
                    arguments: json!({
                        "evict_seqs": evict,
                        "fold_seqs": fold,
                        "summary": "### 已定结论\n- 采用热文件 + SQLite 冷归档架构，端口 8100。\n### 未闭环待办\n- 推进能力包与元能力。",
                        "memory_ops": [
                            {
                                "op": "write",
                                "scope": "agent:intelligence-hub",
                                "kind": "fact",
                                "tier": "hot",
                                "content": "中枢整理沉淀：默认服务端口 8100，热会话存 sessions/*.json"
                            }
                        ],
                        "note": "摘除废弃分支并压缩核心架构决策"
                    }),
                }],
                ..Default::default()
            });
        }

        let last_user = req
            .messages
            .iter()
            .rev()
            .find(|m| m.role == MessageRole::User)
            .map(|m| m.content.as_str())
            .unwrap_or("");
        let reply = format!("收到并记录：{last_user}");
        if let Some(tx) = events {
            let _ = tx.send(LlmStreamEvent::ContentDelta(reply.clone()));
        }
        Ok(CompletionResponse {
            id: "main-reply".into(),
            model: req.model,
            provider_id: "mock".into(),
            content: reply,
            ..Default::default()
        })
    }
}

fn real_capabilities_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("capabilities")
}

#[tokio::test]
async fn intelligence_hub_forks_session_executes_python_writes_memory_and_archives_history() {
    let tmp = tempdir().unwrap();
    let workspace = tmp.path().join("workspace");
    std::fs::create_dir_all(&workspace).unwrap();
    let paths = DataPaths::from_data_dir(tmp.path().join(".data"));

    let agents = AgentStore::new(paths.clone());
    agents.ensure_hub_bootstrapped().unwrap();
    let sessions = SessionStore::new(paths.clone());
    let archive = ArchiveStore::open(paths.db_path()).unwrap();
    let memory = MemoryStore::open(paths.clone()).unwrap();
    let tasks = HubTaskStore::open(paths.clone()).unwrap();
    let caps = CapabilityRegistry::new(real_capabilities_dir());

    let mock = Arc::new(ScriptedLlm::new(vec![
        CompletionResponse {
            id: "r1".into(),
            model: "mock".into(),
            provider_id: "mock".into(),
            content: String::new(),
            tool_calls: vec![ToolCall {
                id: "c1".into(),
                name: "session_open".into(),
                arguments: json!({
                    "goal": "Create calc.txt and verify with python",
                    "engine": "api"
                }),
            }],
            ..Default::default()
        },
        CompletionResponse {
            id: "r2".into(),
            model: "mock".into(),
            provider_id: "mock".into(),
            content: String::new(),
            tool_calls: vec![
                ToolCall {
                    id: "c2".into(),
                    name: "write".into(),
                    arguments: json!({ "path": "calc.txt", "content": "21" }),
                },
                ToolCall {
                    id: "c3".into(),
                    name: "bash".into(),
                    arguments: json!({
                        "command": "python3 -c \"print(int(open('calc.txt').read()) * 2)\""
                    }),
                },
            ],
            ..Default::default()
        },
        CompletionResponse {
            id: "r3".into(),
            model: "mock".into(),
            provider_id: "mock".into(),
            content: String::new(),
            tool_calls: vec![ToolCall {
                id: "c4".into(),
                name: "session_done".into(),
                arguments: json!({ "summary": "Wrote calc.txt and python verified result=42." }),
            }],
            ..Default::default()
        },
        CompletionResponse {
            id: "r4".into(),
            model: "mock".into(),
            provider_id: "mock".into(),
            content: String::new(),
            tool_calls: vec![ToolCall {
                id: "c5".into(),
                name: "memory_write".into(),
                arguments: json!({
                    "scope": "agent:intelligence-hub",
                    "kind": "fact",
                    "content": "calc.txt 经过 Python 实测计算结果为 42",
                    "tier": "hot"
                }),
            }],
            ..Default::default()
        },
        CompletionResponse {
            id: "r5".into(),
            model: "mock".into(),
            provider_id: "mock".into(),
            content: "已完成文件写入与 Python 实测，结果为 42，并已记入热记忆。".into(),
            ..Default::default()
        },
    ]));

    let runtime = Runtime::with_custom_client(
        mock,
        AcpRuntime::default(),
        "mock",
        agents,
        sessions.clone(),
        archive.clone(),
        memory.clone(),
        tasks,
        caps,
        CompactPolicy::default(),
        &workspace,
    );

    let (tx, mut rx) = mpsc::unbounded_channel();
    let outcome = runtime
        .run_turn(
            TurnRequest {
                agent_id: HUB_AGENT_ID.into(),
                session_id: MAIN_SESSION_ID.into(),
                message: "帮我写个 calc.txt 并用 Python 算两倍".into(),
                images: Vec::new(),
                model_override: None,
            },
            Some(tx),
        )
        .await
        .unwrap();

    assert!(outcome.content.contains("42"));
    assert_eq!(
        std::fs::read_to_string(workspace.join("calc.txt")).unwrap(),
        "21"
    );

    let active_sessions = sessions.list(HUB_AGENT_ID).unwrap();
    assert_eq!(active_sessions.len(), 1);
    assert_eq!(active_sessions[0].id, MAIN_SESSION_ID);

    let hot_md = memory
        .read_hot(&MemoryScope::Agent(HUB_AGENT_ID.into()))
        .unwrap();
    assert!(hot_md.contains("42"));
    let recalled = memory.recall("实测 计算 42", None, 5).unwrap();
    assert_eq!(recalled.len(), 1);

    let history_hits = archive
        .search_history("calc", Some(HUB_AGENT_ID), None, 20)
        .unwrap();
    assert!(history_hits.len() >= 2);

    let mut saw_forked = false;
    let mut saw_finished = false;
    let mut saw_done = false;
    while let Ok(ev) = rx.try_recv() {
        match ev {
            RuntimeEvent::SessionForked { .. } => saw_forked = true,
            RuntimeEvent::SessionFinished { ok: true, .. } => saw_finished = true,
            RuntimeEvent::Done { .. } => saw_done = true,
            _ => {}
        }
    }
    assert!(saw_forked && saw_finished && saw_done);
}

#[tokio::test]
async fn host_triggers_nonblocking_hub_compact_when_main_session_hits_threshold() {
    let tmp = tempdir().unwrap();
    let workspace = tmp.path().join("workspace");
    std::fs::create_dir_all(&workspace).unwrap();
    let paths = DataPaths::from_data_dir(tmp.path().join(".data"));

    let agents = AgentStore::new(paths.clone());
    agents.ensure_hub_bootstrapped().unwrap();
    let sessions = SessionStore::new(paths.clone());
    let archive = ArchiveStore::open(paths.db_path()).unwrap();
    let memory = MemoryStore::open(paths.clone()).unwrap();
    let tasks = HubTaskStore::open(paths.clone()).unwrap();
    let caps = CapabilityRegistry::new(real_capabilities_dir());

    let compact_entered = Arc::new(Notify::new());
    let allow_compact_finish = Arc::new(Notify::new());
    let saw_compact_pack_prompt = Arc::new(Mutex::new(false));
    let mock = Arc::new(CompactAwareMockLlm {
        compact_entered: compact_entered.clone(),
        allow_compact_finish: allow_compact_finish.clone(),
        saw_compact_pack_prompt: saw_compact_pack_prompt.clone(),
        compact_step: Arc::new(Mutex::new(0)),
    });

    let policy = CompactPolicy {
        context_tokens: 240,
        soft_watermark_ratio: 0.50,
        keep_recent_entries: 2,
        min_compactable_entries: 4,
    };

    let runtime = Runtime::with_custom_client(
        mock,
        AcpRuntime::default(),
        "mock",
        agents,
        sessions.clone(),
        archive.clone(),
        memory.clone(),
        tasks.clone(),
        caps,
        policy,
        &workspace,
    );

    for msg in [
        "废弃方案：先考虑把全部状态存成七八个散落的脚本和定时轮询文件，算了直接取消这个方案！",
        "正式拍板：采用热文件存 agent.json、sessions/*.json、memory.md，SQLite 保存全量历史与 FTS5 召回，服务监听 8100 端口。",
        "接下来我们要把系统基础能力跑通，包括会话管理、中枢任务管理、上下文整理技能包与非阻塞后台压缩闭环。",
    ] {
        runtime
            .run_turn(
                TurnRequest {
                    agent_id: HUB_AGENT_ID.into(),
                    session_id: MAIN_SESSION_ID.into(),
                    message: msg.into(),
                    images: Vec::new(),
                    model_override: None,
                },
                None,
            )
            .await
            .unwrap();
    }

    tokio::time::timeout(Duration::from_secs(3), compact_entered.notified())
        .await
        .expect("host should auto-open hub compact session upon hitting threshold");

    let running_tasks = tasks
        .list(
            Some(HubTaskStatus::Running),
            Some(HubTaskKind::SessionCompact),
            None,
            10,
        )
        .unwrap();
    assert_eq!(running_tasks.len(), 1);
    let task = &running_tasks[0];
    assert_eq!(task.created_by, "host_threshold");
    assert_eq!(task.target_agent_id, HUB_AGENT_ID);
    assert_eq!(task.target_session_id, MAIN_SESSION_ID);
    assert_eq!(task.skill_pack.as_deref(), Some(SESSION_COMPACT_CAPABILITY_ID));
    let worker_sid = task
        .worker_session_id
        .clone()
        .expect("worker_session_id set while running");
    assert!(worker_sid.starts_with("compact-"));
    assert!(sessions.get(HUB_AGENT_ID, &worker_sid).await.is_ok());

    let concurrent_reply = runtime
        .run_turn(
            TurnRequest {
                agent_id: HUB_AGENT_ID.into(),
                session_id: MAIN_SESSION_ID.into(),
                message: "后台整理期间的新热对话：请绝不要丢失我这句话！".into(),
                images: Vec::new(),
                model_override: None,
            },
            None,
        )
        .await
        .unwrap();
    assert!(concurrent_reply.content.contains("后台整理期间的新热对话"));

    allow_compact_finish.notify_one();

    let mut finished = None;
    for _ in 0..40 {
        if let Some(t) = tasks.get(&task.id).unwrap() {
            if t.status == HubTaskStatus::Completed {
                finished = Some(t);
                break;
            }
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    let finished = finished.expect("compact task should transition to Completed");
    assert!(*saw_compact_pack_prompt.lock().unwrap());

    let result_val = finished.result.expect("task result recorded");
    assert!(result_val["evicted_count"].as_u64().unwrap() >= 1);
    assert!(result_val["folded_count"].as_u64().unwrap() >= 1);

    assert!(sessions.get(HUB_AGENT_ID, &worker_sid).await.is_err());
    let active_sessions = sessions.list(HUB_AGENT_ID).unwrap();
    assert_eq!(active_sessions.len(), 1);
    assert_eq!(active_sessions[0].id, MAIN_SESSION_ID);

    let main = sessions.get(HUB_AGENT_ID, MAIN_SESSION_ID).await.unwrap();
    assert!(main.summary.as_deref().unwrap_or("").contains("8100"));
    assert!(!main.entries.iter().any(|e| e.content.contains("废弃方案")));
    assert!(main
        .entries
        .iter()
        .any(|e| e.content.contains("后台整理期间的新热对话")));

    let hot_md = memory
        .read_hot(&MemoryScope::Agent(HUB_AGENT_ID.into()))
        .unwrap();
    assert!(hot_md.contains("中枢整理沉淀"));

    let evicted_in_db = archive
        .search_history("废弃方案", Some(HUB_AGENT_ID), Some(MAIN_SESSION_ID), 10)
        .unwrap();
    assert!(!evicted_in_db.is_empty());
    let compact_in_db = archive
        .list_session_history(HUB_AGENT_ID, Some(&worker_sid), 20, None)
        .unwrap();
    assert!(!compact_in_db.is_empty());
}

#[tokio::test]
async fn intelligence_hub_patrols_sessions_and_creates_compact_task_autonomously() {
    let tmp = tempdir().unwrap();
    let workspace = tmp.path().join("workspace");
    std::fs::create_dir_all(&workspace).unwrap();
    let paths = DataPaths::from_data_dir(tmp.path().join(".data"));

    let agents = AgentStore::new(paths.clone());
    agents.ensure_hub_bootstrapped().unwrap();
    let sessions = SessionStore::new(paths.clone());
    let archive = ArchiveStore::open(paths.db_path()).unwrap();
    let memory = MemoryStore::open(paths.clone()).unwrap();
    let tasks = HubTaskStore::open(paths.clone()).unwrap();
    let caps = CapabilityRegistry::new(real_capabilities_dir());

    sessions.load_or_create_main(HUB_AGENT_ID).await.unwrap();
    let mut seed_entries = Vec::new();
    for i in 1..=6 {
        let content = if i <= 2 {
            format!("废弃方案第 {i} 条：旧方案已取消")
        } else {
            format!("正式架构结论第 {i} 条：保留热文件与冷库索引")
        };
        let seq = archive
            .append(&NewHistoryEntry {
                agent_id: HUB_AGENT_ID,
                session_id: MAIN_SESSION_ID,
                session_kind: SessionKind::Main,
                role: if i % 2 == 1 {
                    MessageRole::User
                } else {
                    MessageRole::Assistant
                },
                content: &content,
                thinking: None,
                tool_calls: &[],
                tool_call_id: None,
                tool_name: None,
                tool_path: None,
                created_at: Utc::now(),
            })
            .unwrap();
        seed_entries.push(SessionEntry {
            seq,
            role: if i % 2 == 1 {
                MessageRole::User
            } else {
                MessageRole::Assistant
            },
            content,
            thinking: None,
            images: Vec::new(),
            tool_calls: Vec::new(),
            tool_call_id: None,
            tool_name: None,
            tool_path: None,
            tool_paths: Vec::new(),
            responses_output: Vec::new(),
            created_at: Utc::now(),
        });
    }
    sessions
        .append_entries(HUB_AGENT_ID, MAIN_SESSION_ID, seed_entries)
        .await
        .unwrap();

    struct PatrolMockLlm {
        main_step: Mutex<usize>,
        compact_step: Mutex<usize>,
    }

    #[async_trait]
    impl LlmClient for PatrolMockLlm {
        async fn complete(
            &self,
            req: CompletionRequest,
            _events: Option<EventSink>,
            _cancel: Option<&mut watch::Receiver<bool>>,
        ) -> Result<CompletionResponse, LlmError> {
            let sid = req.window_id.clone().unwrap_or_default();
            if sid.starts_with("compact-") {
                let step = {
                    let mut g = self.compact_step.lock().unwrap();
                    let s = *g;
                    *g += 1;
                    s
                };
                if step == 0 {
                    return Ok(CompletionResponse {
                        id: "ps1".into(),
                        model: req.model,
                        provider_id: "mock".into(),
                        tool_calls: vec![ToolCall {
                            id: "psc1".into(),
                            name: "session_compact_inspect".into(),
                            arguments: json!({}),
                        }],
                        ..Default::default()
                    });
                }
                return Ok(CompletionResponse {
                    id: "ps2".into(),
                    model: req.model,
                    provider_id: "mock".into(),
                    tool_calls: vec![ToolCall {
                        id: "psc2".into(),
                        name: "session_compact_apply".into(),
                        arguments: json!({
                            "evict_seqs": [1, 2],
                            "fold_seqs": [3, 4],
                            "summary": "巡检压缩完成：已摘除废弃方案，保留正式架构结论。",
                            "note": "hub patrol compaction"
                        }),
                    }],
                    ..Default::default()
                });
            }

            let step = {
                let mut g = self.main_step.lock().unwrap();
                let s = *g;
                *g += 1;
                s
            };
            match step {
                0 => Ok(CompletionResponse {
                    id: "pm1".into(),
                    model: req.model,
                    provider_id: "mock".into(),
                    tool_calls: vec![ToolCall {
                        id: "pmc1".into(),
                        name: "hub_session_list".into(),
                        arguments: json!({}),
                    }],
                    ..Default::default()
                }),
                1 => Ok(CompletionResponse {
                    id: "pm2".into(),
                    model: req.model,
                    provider_id: "mock".into(),
                    tool_calls: vec![ToolCall {
                        id: "pmc2".into(),
                        name: "hub_task_create".into(),
                        arguments: json!({
                            "target_agent_id": "intelligence-hub",
                            "target_session_id": "main",
                            "keep_recent_entries": 2,
                            "reason": "hub patrol decided to compact old entries"
                        }),
                    }],
                    ..Default::default()
                }),
                _ => Ok(CompletionResponse {
                    id: "pm3".into(),
                    model: req.model,
                    provider_id: "mock".into(),
                    content: "巡检完成，已为主会话创建整理任务并交由后台压缩窗执行。".into(),
                    ..Default::default()
                }),
            }
        }
    }

    let runtime = Runtime::with_custom_client(
        Arc::new(PatrolMockLlm {
            main_step: Mutex::new(0),
            compact_step: Mutex::new(0),
        }),
        AcpRuntime::default(),
        "mock",
        agents,
        sessions.clone(),
        archive,
        memory,
        tasks.clone(),
        caps,
        CompactPolicy::default(),
        &workspace,
    );

    let reply = runtime
        .run_turn(
            TurnRequest {
                agent_id: HUB_AGENT_ID.into(),
                session_id: MAIN_SESSION_ID.into(),
                message: "巡检一下会话，帮我把主会话压缩一下".into(),
                images: Vec::new(),
                model_override: None,
            },
            None,
        )
        .await
        .unwrap();
    assert!(reply.content.contains("巡检完成"));

    let mut completed = None;
    for _ in 0..40 {
        let list = tasks
            .list(
                Some(HubTaskStatus::Completed),
                Some(HubTaskKind::SessionCompact),
                None,
                5,
            )
            .unwrap();
        if let Some(t) = list.into_iter().next() {
            completed = Some(t);
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    let completed = completed.expect("hub_patrol compact task should complete");
    assert_eq!(completed.created_by, "hub_patrol");
    let worker_sid = completed.worker_session_id.unwrap();
    assert!(sessions.get(HUB_AGENT_ID, &worker_sid).await.is_err());

    let main = sessions.get(HUB_AGENT_ID, MAIN_SESSION_ID).await.unwrap();
    assert!(main
        .summary
        .as_deref()
        .unwrap_or("")
        .contains("巡检压缩完成"));
    assert!(!main.entries.iter().any(|e| e.seq == 1 || e.seq == 2));
}

#[tokio::test]
async fn startup_recovery_clears_stale_inflight_tasks_and_orphan_compact_files() {
    let tmp = tempdir().unwrap();
    let workspace = tmp.path().join("workspace");
    std::fs::create_dir_all(&workspace).unwrap();
    let paths = DataPaths::from_data_dir(tmp.path().join(".data"));

    let agents = AgentStore::new(paths.clone());
    agents.ensure_hub_bootstrapped().unwrap();
    let sessions = SessionStore::new(paths.clone());
    let archive = ArchiveStore::open(paths.db_path()).unwrap();
    let memory = MemoryStore::open(paths.clone()).unwrap();
    let tasks = HubTaskStore::open(paths.clone()).unwrap();
    let caps = CapabilityRegistry::new(real_capabilities_dir());

    // Simulate a server crash mid-compaction: a running task + orphan `compact-deadbeef.json` on disk.
    let created = match tasks
        .enqueue_compact(CreateCompactTaskRequest {
            created_by: "host_threshold".into(),
            target_agent_id: HUB_AGENT_ID.into(),
            target_session_id: MAIN_SESSION_ID.into(),
            watermark_seq: 10,
            skill_pack: SESSION_COMPACT_CAPABILITY_ID.into(),
            payload: json!({}),
        })
        .unwrap()
    {
        crate::domain::EnqueueTaskOutcome::Created(t) => t,
        _ => panic!("expected created task"),
    };
    tasks.mark_running(&created.id, "compact-deadbeef").unwrap();
    let now = Utc::now();
    sessions
        .create(&HotSession {
            id: "compact-deadbeef".into(),
            agent_id: HUB_AGENT_ID.into(),
            kind: SessionKind::Compact,
            engine: SessionEngine::Api,
            model: None,
            target_device: None,
            acp_device: None,
            acp_host_device: None,
            acp_session_id: None,
            acp_pending_sync_seqs: Vec::new(),
            acp_synced_guide_hash: None,
            acp_mode: None,
            acp_model: None,
            acp_usage: None,
            parent_session_id: Some(MAIN_SESSION_ID.into()),
            goal: Some("stale".into()),
            cwd: None,
            capability: Some(SESSION_COMPACT_CAPABILITY_ID.into()),
            background: true,
            keep_open: false,
            status: SessionStatus::Active,
            summary: None,
            watermark_seq: 0,
            activated_tool_groups: vec![],
            entries: vec![],
            created_at: now,
            updated_at: now,
        })
        .await
        .unwrap();
    sessions
        .create(&HotSession {
            id: "fork-deadbeef".into(),
            agent_id: HUB_AGENT_ID.into(),
            kind: SessionKind::Fork,
            engine: SessionEngine::Api,
            model: None,
            target_device: None,
            acp_device: None,
            acp_host_device: None,
            acp_session_id: None,
            acp_pending_sync_seqs: Vec::new(),
            acp_synced_guide_hash: None,
            acp_mode: None,
            acp_model: None,
            acp_usage: None,
            parent_session_id: Some(MAIN_SESSION_ID.into()),
            goal: Some("stale background fork".into()),
            cwd: None,
            capability: Some(SESSION_COMPACT_CAPABILITY_ID.into()),
            background: true,
            keep_open: false,
            status: SessionStatus::Active,
            summary: None,
            watermark_seq: 0,
            activated_tool_groups: vec![],
            entries: vec![],
            created_at: now,
            updated_at: now,
        })
        .await
        .unwrap();

    assert!(tasks
        .has_inflight_compact(HUB_AGENT_ID, MAIN_SESSION_ID)
        .unwrap());

    let runtime = Runtime::with_custom_client(
        Arc::new(ScriptedLlm::new(vec![])),
        AcpRuntime::default(),
        "mock",
        agents,
        sessions.clone(),
        archive,
        memory,
        tasks.clone(),
        caps,
        CompactPolicy::default(),
        &workspace,
    );

    let (recovered_tasks, cleaned_sessions) = runtime.recover_on_startup().await.unwrap();
    assert_eq!(recovered_tasks, 1);
    assert_eq!(cleaned_sessions, 2);
    assert!(!tasks
        .has_inflight_compact(HUB_AGENT_ID, MAIN_SESSION_ID)
        .unwrap());
    assert!(sessions
        .get(HUB_AGENT_ID, "compact-deadbeef")
        .await
        .is_err());
    assert!(sessions.get(HUB_AGENT_ID, "fork-deadbeef").await.is_err());

    let updated = tasks.get(&created.id).unwrap().unwrap();
    assert_eq!(updated.status, HubTaskStatus::Failed);
    assert!(updated
        .error
        .as_deref()
        .unwrap_or("")
        .contains("server restart"));
}

#[tokio::test]
async fn concurrent_same_session_turns_do_not_clobber_newer_cancel_handle() {
    let tmp = tempdir().unwrap();
    let workspace = tmp.path().join("workspace");
    std::fs::create_dir_all(&workspace).unwrap();
    let paths = DataPaths::from_data_dir(tmp.path().join(".data"));

    let agents = AgentStore::new(paths.clone());
    agents.ensure_hub_bootstrapped().unwrap();
    let sessions = SessionStore::new(paths.clone());
    let archive = ArchiveStore::open(paths.db_path()).unwrap();
    let memory = MemoryStore::open(paths.clone()).unwrap();
    let tasks = HubTaskStore::open(paths.clone()).unwrap();
    let caps = CapabilityRegistry::new(real_capabilities_dir());

    struct CancelAwareLlm {
        turn1_started: Arc<Notify>,
        turn2_started: Arc<Notify>,
        call_num: Mutex<usize>,
    }

    #[async_trait]
    impl LlmClient for CancelAwareLlm {
        async fn complete(
            &self,
            req: CompletionRequest,
            _events: Option<EventSink>,
            cancel: Option<&mut watch::Receiver<bool>>,
        ) -> Result<CompletionResponse, LlmError> {
            let num = {
                let mut g = self.call_num.lock().unwrap();
                *g += 1;
                *g
            };
            if num == 1 {
                self.turn1_started.notify_one();
            } else {
                self.turn2_started.notify_one();
            }
            if let Some(rx) = cancel {
                loop {
                    if *rx.borrow() {
                        return Err(LlmError::Cancelled);
                    }
                    if rx.changed().await.is_err() {
                        break;
                    }
                }
            }
            Ok(CompletionResponse {
                id: format!("r-{num}"),
                model: req.model,
                provider_id: "mock".into(),
                content: "unexpected".into(),
                ..Default::default()
            })
        }
    }

    let turn1_started = Arc::new(Notify::new());
    let turn2_started = Arc::new(Notify::new());
    let runtime = Runtime::with_custom_client(
        Arc::new(CancelAwareLlm {
            turn1_started: turn1_started.clone(),
            turn2_started: turn2_started.clone(),
            call_num: Mutex::new(0),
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

    let rt1 = runtime.clone();
    let h1 = tokio::spawn(async move {
        rt1.run_turn(
            TurnRequest {
                agent_id: HUB_AGENT_ID.into(),
                session_id: MAIN_SESSION_ID.into(),
                message: "first slow turn".into(),
                images: vec![],
                model_override: None,
            },
            None,
        )
        .await
    });
    turn1_started.notified().await;

    let rt2 = runtime.clone();
    let h2 = tokio::spawn(async move {
        rt2.run_turn(
            TurnRequest {
                agent_id: HUB_AGENT_ID.into(),
                session_id: MAIN_SESSION_ID.into(),
                message: "second turn".into(),
                images: vec![],
                model_override: None,
            },
            None,
        )
        .await
    });

    let res1 = tokio::time::timeout(Duration::from_secs(2), h1)
        .await
        .expect("turn 1 should unwind quickly")
        .unwrap();
    assert!(res1.is_err());

    tokio::time::timeout(Duration::from_secs(2), turn2_started.notified())
        .await
        .expect("turn 2 should start after turn 1 finishes");

    assert!(runtime.stop(HUB_AGENT_ID, MAIN_SESSION_ID));
    let res2 = tokio::time::timeout(Duration::from_secs(2), h2)
        .await
        .expect("turn 2 should cancel cleanly via stop()")
        .unwrap();
    assert!(res2.is_err());
}

#[tokio::test]
async fn background_fork_runs_nonblocking_and_delivers_completion_callback() {
    let tmp = tempdir().unwrap();
    let workspace = tmp.path().join("workspace");
    std::fs::create_dir_all(&workspace).unwrap();
    let paths = DataPaths::from_data_dir(tmp.path().join(".data"));

    let agents = AgentStore::new(paths.clone());
    agents.ensure_hub_bootstrapped().unwrap();
    let sessions = SessionStore::new(paths.clone());
    let archive = ArchiveStore::open(paths.db_path()).unwrap();
    let memory = MemoryStore::open(paths.clone()).unwrap();
    let tasks = HubTaskStore::open(paths.clone()).unwrap();
    let caps = CapabilityRegistry::new(real_capabilities_dir());

    struct BgForkMockLlm {
        fork_entered: Arc<Notify>,
        allow_fork_finish: Arc<Notify>,
        callback_turn_done: Arc<Notify>,
    }

    #[async_trait]
    impl LlmClient for BgForkMockLlm {
        async fn complete(
            &self,
            req: CompletionRequest,
            events: Option<EventSink>,
            _cancel: Option<&mut watch::Receiver<bool>>,
        ) -> Result<CompletionResponse, LlmError> {
            let sid = req.window_id.clone().unwrap_or_default();
            if sid.starts_with("fork-") {
                self.fork_entered.notify_one();
                self.allow_fork_finish.notified().await;
                return Ok(CompletionResponse {
                    id: "fork-done".into(),
                    model: req.model,
                    provider_id: "mock".into(),
                    tool_calls: vec![ToolCall {
                        id: "fd1".into(),
                        name: "session_done".into(),
                        arguments: json!({
                            "summary": "Audit complete: 0 critical bugs, 2 perf wins."
                        }),
                    }],
                    ..Default::default()
                });
            }

            let last_msg = req.messages.last().unwrap();
            // After tool result in main, produce final text reply.
            if last_msg.role == MessageRole::Tool {
                let reply: String = if last_msg.content.contains("\"forks\"") {
                    "查了一下，后台子窗仍在运行中。".into()
                } else if last_msg.content.contains("\"background\":true") {
                    "已派发后台子窗执行，你可以继续正常对话，完成后我会第一时间同步结果。".into()
                } else {
                    "tool handled".into()
                };
                if let Some(tx) = events {
                    let _ = tx.send(LlmStreamEvent::ContentDelta(reply.clone()));
                }
                return Ok(CompletionResponse {
                    id: "main-after-tool".into(),
                    model: req.model,
                    provider_id: "mock".into(),
                    content: reply,
                    ..Default::default()
                });
            }

            let text = last_msg.content.as_str();
            if text.contains("深度审计") {
                return Ok(CompletionResponse {
                    id: "main-spawn".into(),
                    model: req.model,
                    provider_id: "mock".into(),
                    tool_calls: vec![ToolCall {
                        id: "open1".into(),
                        name: "session_open".into(),
                        arguments: json!({
                            "goal": "Run deep audit in background",
                            "engine": "api",
                            "background": true
                        }),
                    }],
                    ..Default::default()
                });
            }
            if text.contains("后台跑得怎么样") {
                return Ok(CompletionResponse {
                    id: "main-status".into(),
                    model: req.model,
                    provider_id: "mock".into(),
                    tool_calls: vec![ToolCall {
                        id: "st1".into(),
                        name: "session_status".into(),
                        arguments: json!({}),
                    }],
                    ..Default::default()
                });
            }
            if text.contains("[Background Fork Completed]") {
                assert!(text.contains("Audit complete: 0 critical bugs, 2 perf wins."));
                let reply = "后台深度审计已完成：0 严重缺陷，发现 2 处性能优化点。".to_owned();
                if let Some(tx) = events {
                    let _ = tx.send(LlmStreamEvent::ContentDelta(reply.clone()));
                }
                self.callback_turn_done.notify_one();
                return Ok(CompletionResponse {
                    id: "main-callback-report".into(),
                    model: req.model,
                    provider_id: "mock".into(),
                    content: reply,
                    ..Default::default()
                });
            }

            Ok(CompletionResponse {
                id: "main-fallback".into(),
                model: req.model,
                provider_id: "mock".into(),
                content: format!("echo: {text}"),
                ..Default::default()
            })
        }
    }

    let fork_entered = Arc::new(Notify::new());
    let allow_fork_finish = Arc::new(Notify::new());
    let callback_turn_done = Arc::new(Notify::new());

    let runtime = Runtime::with_custom_client(
        Arc::new(BgForkMockLlm {
            fork_entered: fork_entered.clone(),
            allow_fork_finish: allow_fork_finish.clone(),
            callback_turn_done: callback_turn_done.clone(),
        }),
        AcpRuntime::default(),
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

    let mut bus_rx = runtime.subscribe_events();

    // 1. User requests heavy work -> Main spawns background fork and replies IMMEDIATELY!
    let turn1 = runtime
        .run_turn(
            TurnRequest {
                agent_id: HUB_AGENT_ID.into(),
                session_id: MAIN_SESSION_ID.into(),
                message: "帮我做一次深度审计".into(),
                images: vec![],
                model_override: None,
            },
            None,
        )
        .await
        .unwrap();
    assert!(turn1.content.contains("已派发后台子窗"));

    tokio::time::timeout(Duration::from_secs(2), fork_entered.notified())
        .await
        .expect("background fork should be actively running");

    // 2. While background fork is STILL blocked, verify fork status and chat concurrently on Main!
    let forks_running = runtime.list_forks(Some(HUB_AGENT_ID));
    assert_eq!(forks_running.len(), 1);
    assert_eq!(forks_running[0].status, ForkRunStatus::Running);
    assert!(forks_running[0].background);
    let fork_sid = forks_running[0].session_id.clone();

    let turn2 = runtime
        .run_turn(
            TurnRequest {
                agent_id: HUB_AGENT_ID.into(),
                session_id: MAIN_SESSION_ID.into(),
                message: "顺便问下后台跑得怎么样？".into(),
                images: vec![],
                model_override: None,
            },
            None,
        )
        .await
        .unwrap();
    assert!(turn2.content.contains("仍在运行中"));

    // 3. Release background fork -> completes, cleans hot file, and wakes Main via callback!
    allow_fork_finish.notify_one();
    tokio::time::timeout(Duration::from_secs(3), callback_turn_done.notified())
        .await
        .expect("main session should automatically receive and synthesize fork callback");

    // Wait briefly for callback turn cleanup & Done broadcast.
    let mut saw_bg_forked = false;
    let mut saw_bg_finished = false;
    let mut saw_callback_delivered = false;
    let mut saw_callback_done = false;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    while tokio::time::Instant::now() < deadline {
        match tokio::time::timeout(Duration::from_millis(200), bus_rx.recv()).await {
            Ok(Ok(b)) => match b.event {
                RuntimeEvent::SessionForked {
                    background: true,
                    session_id,
                    ..
                } if session_id == fork_sid => saw_bg_forked = true,
                RuntimeEvent::SessionFinished {
                    background: true,
                    ok: true,
                    session_id,
                    ..
                } if session_id == fork_sid => saw_bg_finished = true,
                RuntimeEvent::ForkCallbackDelivered {
                    triggered_turn: true,
                    fork_session_ids,
                    ..
                } if fork_session_ids == vec![fork_sid.clone()] => saw_callback_delivered = true,
                RuntimeEvent::Done {
                    session_id,
                    content,
                    ..
                } if session_id == MAIN_SESSION_ID && content.contains("2 处性能优化点") => {
                    saw_callback_done = true;
                    break;
                }
                _ => {}
            },
            _ => {
                if saw_callback_done {
                    break;
                }
            }
        }
    }
    assert!(
        saw_bg_forked,
        "expected SessionForked(background=true) on bus"
    );
    assert!(
        saw_bg_finished,
        "expected SessionFinished(background=true, ok=true) on bus"
    );
    assert!(
        saw_callback_delivered,
        "expected ForkCallbackDelivered(triggered_turn=true) on bus"
    );
    assert!(
        saw_callback_done,
        "expected Main callback Done event on bus"
    );

    // Hot fork file cleaned up; registry shows Completed; Main hot JSON contains both user chat & callback report!
    assert!(sessions.get(HUB_AGENT_ID, &fork_sid).await.is_err());
    let rec = runtime.get_fork(&fork_sid).unwrap();
    assert_eq!(rec.status, ForkRunStatus::Completed);
    assert!(rec
        .summary
        .as_deref()
        .unwrap_or("")
        .contains("Audit complete"));

    let main_hot = sessions.get(HUB_AGENT_ID, MAIN_SESSION_ID).await.unwrap();
    assert!(main_hot
        .entries
        .iter()
        .any(|e| e.content.contains("顺便问下后台跑得怎么样")));
    assert!(main_hot
        .entries
        .iter()
        .any(|e| e.content.contains("2 处性能优化点")));

    let archived_fork = archive
        .list_session_history(HUB_AGENT_ID, Some(&fork_sid), 20, None)
        .unwrap();
    assert!(!archived_fork.is_empty());
}

#[tokio::test]
async fn concurrent_background_forks_coalesce_without_cancelling_active_user_turn() {
    let tmp = tempdir().unwrap();
    let workspace = tmp.path().join("workspace");
    std::fs::create_dir_all(&workspace).unwrap();
    let paths = DataPaths::from_data_dir(tmp.path().join(".data"));

    let agents = AgentStore::new(paths.clone());
    agents.ensure_hub_bootstrapped().unwrap();
    let sessions = SessionStore::new(paths.clone());
    let archive = ArchiveStore::open(paths.db_path()).unwrap();
    let memory = MemoryStore::open(paths.clone()).unwrap();
    let tasks = HubTaskStore::open(paths.clone()).unwrap();
    let caps = CapabilityRegistry::new(real_capabilities_dir());

    struct CoalesceMockLlm {
        forks_entered_count: Arc<Mutex<usize>>,
        both_forks_entered: Arc<Notify>,
        allow_forks_finish: Arc<Notify>,
        user_turn2_entered: Arc<Notify>,
        allow_user_turn2_finish: Arc<Notify>,
        callback_prompts: Arc<Mutex<Vec<String>>>,
        callback_done: Arc<Notify>,
    }

    #[async_trait]
    impl LlmClient for CoalesceMockLlm {
        async fn complete(
            &self,
            req: CompletionRequest,
            _events: Option<EventSink>,
            cancel: Option<&mut watch::Receiver<bool>>,
        ) -> Result<CompletionResponse, LlmError> {
            let sid = req.window_id.clone().unwrap_or_default();
            if sid.starts_with("fork-") {
                let is_a = req
                    .messages
                    .iter()
                    .any(|m| m.role == MessageRole::User && m.content.contains("Task Alpha"));
                {
                    let mut c = self.forks_entered_count.lock().unwrap();
                    *c += 1;
                    if *c == 2 {
                        self.both_forks_entered.notify_one();
                    }
                }
                self.allow_forks_finish.notified().await;
                let summary = if is_a {
                    "Alpha finished cleanly"
                } else {
                    "Beta finished cleanly"
                };
                return Ok(CompletionResponse {
                    id: format!("done-{sid}"),
                    model: req.model,
                    provider_id: "mock".into(),
                    tool_calls: vec![ToolCall {
                        id: format!("tc-{sid}"),
                        name: "session_done".into(),
                        arguments: json!({ "summary": summary }),
                    }],
                    ..Default::default()
                });
            }

            let last = req.messages.last().unwrap();
            if last.role == MessageRole::Tool {
                return Ok(CompletionResponse {
                    id: "spawn-ack".into(),
                    model: req.model,
                    provider_id: "mock".into(),
                    content: "已并发派发 Alpha 和 Beta 两个后台任务。".into(),
                    ..Default::default()
                });
            }
            if last.content.contains("并发跑两个任务") {
                return Ok(CompletionResponse {
                    id: "spawn-two".into(),
                    model: req.model,
                    provider_id: "mock".into(),
                    tool_calls: vec![
                        ToolCall {
                            id: "f-alpha".into(),
                            name: "session_open".into(),
                            arguments: json!({
                                "goal": "Task Alpha",
                                "background": true
                            }),
                        },
                        ToolCall {
                            id: "f-beta".into(),
                            name: "session_open".into(),
                            arguments: json!({
                                "goal": "Task Beta",
                                "background": true
                            }),
                        },
                    ],
                    ..Default::default()
                });
            }
            if last.content.contains("不要打断我当前的聊天") {
                self.user_turn2_entered.notify_one();
                if let Some(rx) = cancel {
                    tokio::select! {
                        () = self.allow_user_turn2_finish.notified() => {}
                        _ = rx.changed() => {
                            if *rx.borrow() {
                                return Err(LlmError::Cancelled);
                            }
                        }
                    }
                } else {
                    self.allow_user_turn2_finish.notified().await;
                }
                return Ok(CompletionResponse {
                    id: "user2-ok".into(),
                    model: req.model,
                    provider_id: "mock".into(),
                    content: "放心，当前聊天全程未被后台回流打断！".into(),
                    ..Default::default()
                });
            }
            if last.content.contains("[Background Fork Completed]") {
                self.callback_prompts
                    .lock()
                    .unwrap()
                    .push(last.content.clone());
                self.callback_done.notify_one();
                return Ok(CompletionResponse {
                    id: "cb-batch".into(),
                    model: req.model,
                    provider_id: "mock".into(),
                    content: "两个后台任务 Alpha 和 Beta 已合并汇报完毕。".into(),
                    ..Default::default()
                });
            }

            Ok(CompletionResponse {
                id: "other".into(),
                model: req.model,
                provider_id: "mock".into(),
                content: "ok".into(),
                ..Default::default()
            })
        }
    }

    let forks_entered_count = Arc::new(Mutex::new(0));
    let both_forks_entered = Arc::new(Notify::new());
    let allow_forks_finish = Arc::new(Notify::new());
    let user_turn2_entered = Arc::new(Notify::new());
    let allow_user_turn2_finish = Arc::new(Notify::new());
    let callback_prompts = Arc::new(Mutex::new(Vec::new()));
    let callback_done = Arc::new(Notify::new());

    let runtime = Runtime::with_custom_client(
        Arc::new(CoalesceMockLlm {
            forks_entered_count,
            both_forks_entered: both_forks_entered.clone(),
            allow_forks_finish: allow_forks_finish.clone(),
            user_turn2_entered: user_turn2_entered.clone(),
            allow_user_turn2_finish: allow_user_turn2_finish.clone(),
            callback_prompts: callback_prompts.clone(),
            callback_done: callback_done.clone(),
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

    // 1. Spawn two parallel background forks.
    let t1 = runtime
        .run_turn(
            TurnRequest {
                agent_id: HUB_AGENT_ID.into(),
                session_id: MAIN_SESSION_ID.into(),
                message: "请并发跑两个任务".into(),
                images: vec![],
                model_override: None,
            },
            None,
        )
        .await
        .unwrap();
    assert!(t1.content.contains("并发派发"));

    tokio::time::timeout(Duration::from_secs(2), both_forks_entered.notified())
        .await
        .expect("both background forks should start in parallel");

    // 2. Start an in-flight user turn on Main.
    let rt_user2 = runtime.clone();
    let user2_handle = tokio::spawn(async move {
        rt_user2
            .run_turn(
                TurnRequest {
                    agent_id: HUB_AGENT_ID.into(),
                    session_id: MAIN_SESSION_ID.into(),
                    message: "我正在聊别的，不要打断我当前的聊天".into(),
                    images: vec![],
                    model_override: None,
                },
                None,
            )
            .await
    });
    tokio::time::timeout(Duration::from_secs(2), user_turn2_entered.notified())
        .await
        .expect("user turn 2 should enter LLM call");

    // 3. Let BOTH background forks finish WHILE user turn 2 is still in progress!
    allow_forks_finish.notify_waiters();
    for _ in 0..40 {
        let done_count = runtime
            .list_forks(Some(HUB_AGENT_ID))
            .into_iter()
            .filter(|f| f.status == ForkRunStatus::Completed)
            .count();
        if done_count == 2 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(
        runtime
            .list_forks(Some(HUB_AGENT_ID))
            .into_iter()
            .filter(|f| f.status == ForkRunStatus::Completed)
            .count(),
        2
    );

    // Give callback worker a moment to hit `turn_lock` and verify it did NOT cancel user turn 2!
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(callback_prompts.lock().unwrap().is_empty());

    // 4. Finish user turn 2 cleanly, then verify BOTH forks coalesce into ONE callback turn!
    allow_user_turn2_finish.notify_one();
    let user2_res = tokio::time::timeout(Duration::from_secs(2), user2_handle)
        .await
        .expect("user turn 2 should finish")
        .unwrap()
        .expect("user turn 2 must NOT be cancelled by background callbacks");
    assert!(user2_res.content.contains("未被后台回流打断"));

    tokio::time::timeout(Duration::from_secs(2), callback_done.notified())
        .await
        .expect("coalesced callback turn should run right after user turn 2");
    tokio::time::sleep(Duration::from_millis(60)).await;

    let prompts = callback_prompts.lock().unwrap();
    assert_eq!(
        prompts.len(),
        1,
        "expected 2 completed forks coalesced into 1 callback turn: {prompts:?}"
    );
    assert!(
        prompts[0].contains("Alpha finished cleanly"),
        "prompts[0] = {}",
        prompts[0]
    );
    assert!(
        prompts[0].contains("Beta finished cleanly"),
        "prompts[0] = {}",
        prompts[0]
    );
}

#[tokio::test]
async fn stopping_running_background_fork_cancels_cleanly_without_waking_parent() {
    let tmp = tempdir().unwrap();
    let workspace = tmp.path().join("workspace");
    std::fs::create_dir_all(&workspace).unwrap();
    let paths = DataPaths::from_data_dir(tmp.path().join(".data"));

    let agents = AgentStore::new(paths.clone());
    agents.ensure_hub_bootstrapped().unwrap();
    let sessions = SessionStore::new(paths.clone());
    let archive = ArchiveStore::open(paths.db_path()).unwrap();
    let memory = MemoryStore::open(paths.clone()).unwrap();
    let tasks = HubTaskStore::open(paths.clone()).unwrap();
    let caps = CapabilityRegistry::new(real_capabilities_dir());

    struct CancelForkMockLlm {
        fork_entered: Arc<Notify>,
        callback_woke_parent: Arc<Mutex<bool>>,
    }

    #[async_trait]
    impl LlmClient for CancelForkMockLlm {
        async fn complete(
            &self,
            req: CompletionRequest,
            _events: Option<EventSink>,
            cancel: Option<&mut watch::Receiver<bool>>,
        ) -> Result<CompletionResponse, LlmError> {
            let sid = req.window_id.clone().unwrap_or_default();
            if sid.starts_with("fork-") {
                self.fork_entered.notify_one();
                if let Some(rx) = cancel {
                    loop {
                        if *rx.borrow() {
                            return Err(LlmError::Cancelled);
                        }
                        if rx.changed().await.is_err() {
                            break;
                        }
                    }
                }
                return Ok(CompletionResponse::default());
            }

            let last = req.messages.last().unwrap();
            if last.role == MessageRole::Tool {
                return Ok(CompletionResponse {
                    id: "ack".into(),
                    model: req.model,
                    provider_id: "mock".into(),
                    content: "已放后台跑".into(),
                    ..Default::default()
                });
            }
            if last.content.contains("[Background Fork Completed]") {
                *self.callback_woke_parent.lock().unwrap() = true;
            }
            Ok(CompletionResponse {
                id: "spawn".into(),
                model: req.model,
                provider_id: "mock".into(),
                tool_calls: vec![ToolCall {
                    id: "c-bg".into(),
                    name: "session_open".into(),
                    arguments: json!({
                        "goal": "Long running cancellable job",
                        "background": true
                    }),
                }],
                ..Default::default()
            })
        }
    }

    let fork_entered = Arc::new(Notify::new());
    let callback_woke_parent = Arc::new(Mutex::new(false));
    let runtime = Runtime::with_custom_client(
        Arc::new(CancelForkMockLlm {
            fork_entered: fork_entered.clone(),
            callback_woke_parent: callback_woke_parent.clone(),
        }),
        AcpRuntime::default(),
        "mock",
        agents,
        sessions.clone(),
        archive,
        memory,
        tasks,
        caps,
        CompactPolicy::default(),
        &workspace,
    );

    runtime
        .run_turn(
            TurnRequest {
                agent_id: HUB_AGENT_ID.into(),
                session_id: MAIN_SESSION_ID.into(),
                message: "启动一个后台任务".into(),
                images: vec![],
                model_override: None,
            },
            None,
        )
        .await
        .unwrap();

    tokio::time::timeout(Duration::from_secs(2), fork_entered.notified())
        .await
        .expect("background fork should start");

    let fork_sid = runtime.list_forks(Some(HUB_AGENT_ID))[0].session_id.clone();
    assert!(runtime.stop(HUB_AGENT_ID, &fork_sid));

    for _ in 0..40 {
        if runtime
            .get_fork(&fork_sid)
            .is_some_and(|r| r.status == ForkRunStatus::Cancelled)
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(
        runtime.get_fork(&fork_sid).unwrap().status,
        ForkRunStatus::Cancelled
    );
    assert!(sessions.get(HUB_AGENT_ID, &fork_sid).await.is_err());

    tokio::time::sleep(Duration::from_millis(80)).await;
    assert!(
        !*callback_woke_parent.lock().unwrap(),
        "cancelled background fork must not wake parent main session"
    );
}

#[tokio::test]
async fn single_capability_windows_isolate_prompts_and_chain_serially_via_main() {
    let tmp = tempdir().unwrap();
    let workspace = tmp.path().join("workspace");
    std::fs::create_dir_all(&workspace).unwrap();
    let cap_root = tmp.path().join("capabilities");

    // Create two distinct capabilities: `research` and `writing`.
    let res_dir = cap_root.join("plugins/research");
    std::fs::create_dir_all(&res_dir).unwrap();
    std::fs::write(
        res_dir.join("PLUGIN.yaml"),
        "id: research\nname: Research\nversion: \"1.0.0\"\n",
    )
    .unwrap();
    std::fs::write(res_dir.join("PROMPT.md"), "RESEARCH_PROMPT_TOKEN").unwrap();
    std::fs::write(
        res_dir.join("SKILL.md"),
        "---\nname: research\ndescription: Verify primary facts\n---\nRESEARCH_SKILL_SOP\n",
    )
    .unwrap();

    let wrt_dir = cap_root.join("plugins/writing");
    std::fs::create_dir_all(&wrt_dir).unwrap();
    std::fs::write(
        wrt_dir.join("PLUGIN.yaml"),
        "id: writing\nname: Writing\nversion: \"1.0.0\"\n",
    )
    .unwrap();
    std::fs::write(wrt_dir.join("PROMPT.md"), "WRITING_PROMPT_TOKEN").unwrap();
    std::fs::write(
        wrt_dir.join("SKILL.md"),
        "---\nname: writing\ndescription: Turn notes into clean article\n---\nWRITING_SKILL_SOP\n",
    )
    .unwrap();

    let paths = DataPaths::from_data_dir(tmp.path().join(".data"));
    let agents = AgentStore::new(paths.clone());
    let mut hub = agents.ensure_hub_bootstrapped().unwrap();
    hub.plugins = vec!["research".into(), "writing".into()];
    agents.save(&hub).unwrap();

    let sessions = SessionStore::new(paths.clone());
    let archive = ArchiveStore::open(paths.db_path()).unwrap();
    let memory = MemoryStore::open(paths.clone()).unwrap();
    let tasks = HubTaskStore::open(paths.clone()).unwrap();
    let caps = CapabilityRegistry::new(&cap_root);

    struct ChainMockLlm {
        seen_research_sys: Arc<Mutex<String>>,
        seen_writing_sys: Arc<Mutex<String>>,
        chain_finished: Arc<Notify>,
    }

    #[async_trait]
    impl LlmClient for ChainMockLlm {
        async fn complete(
            &self,
            req: CompletionRequest,
            _events: Option<EventSink>,
            _cancel: Option<&mut watch::Receiver<bool>>,
        ) -> Result<CompletionResponse, LlmError> {
            let sid = req.window_id.clone().unwrap_or_default();
            let sys = req
                .messages
                .first()
                .map(|m| m.content.clone())
                .unwrap_or_default();

            if sid.starts_with("fork-") {
                if sys.contains("mounted_capability: `research`") {
                    *self.seen_research_sys.lock().unwrap() = sys;
                    return Ok(CompletionResponse {
                        id: "res-done".into(),
                        model: req.model,
                        provider_id: "mock".into(),
                        tool_calls: vec![ToolCall {
                            id: "d1".into(),
                            name: "session_done".into(),
                            arguments: json!({
                                "summary": "Research finished. Saved notes to artifacts/facts.md."
                            }),
                        }],
                        ..Default::default()
                    });
                }
                if sys.contains("mounted_capability: `writing`") {
                    *self.seen_writing_sys.lock().unwrap() = sys;
                    return Ok(CompletionResponse {
                        id: "wrt-done".into(),
                        model: req.model,
                        provider_id: "mock".into(),
                        tool_calls: vec![ToolCall {
                            id: "d2".into(),
                            name: "session_done".into(),
                            arguments: json!({
                                "summary": "Article drafted at artifacts/post.md using facts.md."
                            }),
                        }],
                        ..Default::default()
                    });
                }
            }

            let last = req.messages.last().unwrap();
            if last.role == MessageRole::Tool {
                return Ok(CompletionResponse {
                    id: "main-ack".into(),
                    model: req.model,
                    provider_id: "mock".into(),
                    content: "已派发对应能力窗在后台执行。".into(),
                    ..Default::default()
                });
            }
            if last.content.contains("先调研再写稿") {
                // Step 1: open `research` capability window in background.
                return Ok(CompletionResponse {
                    id: "open-research".into(),
                    model: req.model,
                    provider_id: "mock".into(),
                    tool_calls: vec![ToolCall {
                        id: "o1".into(),
                        name: "session_open".into(),
                        arguments: json!({
                            "capability": "research",
                            "goal": "Research topic and save artifacts/facts.md",
                            "background": true
                        }),
                    }],
                    ..Default::default()
                });
            }
            if last.content.contains("[Background Fork Completed]")
                && last.content.contains("artifacts/post.md")
            {
                self.chain_finished.notify_one();
                return Ok(CompletionResponse {
                    id: "final-report".into(),
                    model: req.model,
                    provider_id: "mock".into(),
                    content: "调研与写作两棒能力窗已串线完成，成稿位于 artifacts/post.md。".into(),
                    ..Default::default()
                });
            }
            if last.content.contains("[Background Fork Completed]")
                && last.content.contains("artifacts/facts.md")
            {
                // Step 2 (serial chain via Main!): open `writing` capability window with upstream artifact!
                return Ok(CompletionResponse {
                    id: "open-writing".into(),
                    model: req.model,
                    provider_id: "mock".into(),
                    tool_calls: vec![ToolCall {
                        id: "o2".into(),
                        name: "session_open".into(),
                        arguments: json!({
                            "capability": "writing",
                            "goal": "Draft article based on artifacts/facts.md",
                            "background": true
                        }),
                    }],
                    ..Default::default()
                });
            }

            Ok(CompletionResponse {
                id: "fallback".into(),
                model: req.model,
                provider_id: "mock".into(),
                content: "ok".into(),
                ..Default::default()
            })
        }
    }

    let seen_research_sys = Arc::new(Mutex::new(String::new()));
    let seen_writing_sys = Arc::new(Mutex::new(String::new()));
    let chain_finished = Arc::new(Notify::new());

    let runtime = Runtime::with_custom_client(
        Arc::new(ChainMockLlm {
            seen_research_sys: seen_research_sys.clone(),
            seen_writing_sys: seen_writing_sys.clone(),
            chain_finished: chain_finished.clone(),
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

    runtime
        .run_turn(
            TurnRequest {
                agent_id: HUB_AGENT_ID.into(),
                session_id: MAIN_SESSION_ID.into(),
                message: "帮我先调研再写稿".into(),
                images: vec![],
                model_override: None,
            },
            None,
        )
        .await
        .unwrap();

    tokio::time::timeout(Duration::from_secs(3), chain_finished.notified())
        .await
        .expect("research -> main callback -> writing -> main final report should complete");

    // Verify strict 1-capability-per-window prompt isolation!
    let r_sys = seen_research_sys.lock().unwrap().clone();
    let w_sys = seen_writing_sys.lock().unwrap().clone();
    assert!(r_sys.contains("RESEARCH_PROMPT_TOKEN"));
    assert!(r_sys.contains("RESEARCH_SKILL_SOP"));
    assert!(
        !r_sys.contains("WRITING_PROMPT_TOKEN"),
        "research window must NOT receive writing prompt"
    );

    assert!(w_sys.contains("WRITING_PROMPT_TOKEN"));
    assert!(w_sys.contains("WRITING_SKILL_SOP"));
    assert!(
        !w_sys.contains("RESEARCH_PROMPT_TOKEN"),
        "writing window must NOT receive research prompt"
    );

    let forks = runtime.list_forks(Some(HUB_AGENT_ID));
    assert_eq!(forks.len(), 2);
    assert!(forks.iter().any(
        |f| f.capability.as_deref() == Some("research") && f.status == ForkRunStatus::Completed
    ));
    assert!(forks.iter().any(
        |f| f.capability.as_deref() == Some("writing") && f.status == ForkRunStatus::Completed
    ));
}

#[tokio::test]
async fn agent_autonomously_schedules_10min_wakeup_and_host_delivers_on_main() {
    let tmp = tempdir().unwrap();
    let workspace = tmp.path().join("ws");
    std::fs::create_dir_all(&workspace).unwrap();
    let paths = DataPaths::from_data_dir(tmp.path().join(".data"));

    let agents = AgentStore::new(paths.clone());
    agents.ensure_hub_bootstrapped().unwrap();
    let sessions = SessionStore::new(paths.clone());
    let archive = ArchiveStore::open(paths.db_path()).unwrap();
    let memory = MemoryStore::open(paths.clone()).unwrap();
    let tasks = HubTaskStore::open(paths.clone()).unwrap();
    let caps = CapabilityRegistry::new(tmp.path().join("caps"));

    let llm = Arc::new(ScriptedLlm::new(vec![
        // Turn 1, round 1: agent autonomously decides to set a 10-minute wake-up alarm.
        CompletionResponse {
            id: "s1".into(),
            model: "mock".into(),
            provider_id: "mock".into(),
            content: String::new(),
            tool_calls: vec![ToolCall {
                id: "tc-sched".into(),
                name: "schedule".into(),
                arguments: json!({
                    "action": "add",
                    "delay": { "amount": 10, "unit": "minute" },
                    "target": "main",
                    "content": "提醒用户检查生产构建是否通过"
                }),
            }],
            ..Default::default()
        },
        // Turn 1, round 2: confirm to user.
        CompletionResponse {
            id: "s2".into(),
            model: "mock".into(),
            provider_id: "mock".into(),
            content: "好的，已设定 10 分钟后提醒你检查生产构建。".into(),
            ..Default::default()
        },
        // Turn 2 (woken by host scheduler 10 minutes later): deliver reminder.
        CompletionResponse {
            id: "s3".into(),
            model: "mock".into(),
            provider_id: "mock".into(),
            content: "十分钟到了，请检查生产构建是否已通过。".into(),
            ..Default::default()
        },
    ]));

    let runtime = Runtime::with_custom_client(
        llm,
        AcpRuntime::default(),
        "mock",
        agents,
        sessions.clone(),
        archive,
        memory,
        tasks,
        caps,
        CompactPolicy::default(),
        &workspace,
    );
    let mut bus_rx = runtime.subscribe_events();

    let out = runtime
        .run_turn(
            TurnRequest {
                agent_id: HUB_AGENT_ID.into(),
                session_id: MAIN_SESSION_ID.into(),
                message: "十分钟后提醒我检查生产构建".into(),
                images: vec![],
                model_override: None,
            },
            None,
        )
        .await
        .unwrap();
    assert!(out.content.contains("10 分钟后"));

    let active = runtime
        .schedules()
        .list(Some(HUB_AGENT_ID), false, 10)
        .unwrap();
    assert_eq!(active.len(), 1);
    let sched = &active[0];
    assert_eq!(sched.status, ScheduleStatus::Active);
    assert_eq!(sched.target, ScheduleTarget::Main);

    // Host clock ticks 10 minutes later and wakes main session automatically.
    let fired = runtime
        .deliver_due_schedules_at(sched.next_fire_at + chrono::Duration::seconds(1))
        .await
        .unwrap();
    assert_eq!(fired.len(), 1);

    let mut saw_schedule_fired = false;
    let mut saw_wake_done = false;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    while tokio::time::Instant::now() < deadline && !(saw_schedule_fired && saw_wake_done) {
        if let Ok(Ok(ev)) = tokio::time::timeout(Duration::from_millis(200), bus_rx.recv()).await {
            match ev.event {
                RuntimeEvent::ScheduleFired {
                    schedule_id,
                    triggered_turn,
                    ..
                } if schedule_id == sched.id => {
                    assert!(triggered_turn);
                    saw_schedule_fired = true;
                }
                RuntimeEvent::Done { content, .. } if content.contains("十分钟到了") => {
                    saw_wake_done = true;
                }
                _ => {}
            }
        }
    }
    assert!(saw_schedule_fired, "expected ScheduleFired event on bus");
    assert!(
        saw_wake_done,
        "expected woken main session Done event on bus"
    );

    let stored = runtime.schedules().get(&sched.id).unwrap().unwrap();
    assert_eq!(stored.status, ScheduleStatus::Completed);
    assert_eq!(stored.fire_count, 1);
    assert!(stored.last_error.is_none());

    let main_hot = sessions.get(HUB_AGENT_ID, MAIN_SESSION_ID).await.unwrap();
    assert!(main_hot
        .entries
        .iter()
        .any(|e| e.content.contains("十分钟到了")));
}

#[tokio::test]
async fn background_schedule_runs_isolated_session_and_cleans_hot_file() {
    let tmp = tempdir().unwrap();
    let workspace = tmp.path().join("ws");
    std::fs::create_dir_all(&workspace).unwrap();
    let paths = DataPaths::from_data_dir(tmp.path().join(".data"));

    let agents = AgentStore::new(paths.clone());
    agents.ensure_hub_bootstrapped().unwrap();
    let sessions = SessionStore::new(paths.clone());
    let archive = ArchiveStore::open(paths.db_path()).unwrap();
    let memory = MemoryStore::open(paths.clone()).unwrap();
    let tasks = HubTaskStore::open(paths.clone()).unwrap();
    let caps = CapabilityRegistry::new(tmp.path().join("caps"));

    let llm = Arc::new(ScriptedLlm::new(vec![CompletionResponse {
        id: "bg1".into(),
        model: "mock".into(),
        provider_id: "mock".into(),
        content: "后台巡检完成，一切正常。".into(),
        ..Default::default()
    }]));

    let runtime = Runtime::with_custom_client(
        llm,
        AcpRuntime::default(),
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
    let mut bus_rx = runtime.subscribe_events();

    let sched = runtime
        .create_schedule(
            CreateScheduleRequest {
                agent_id: HUB_AGENT_ID.into(),
                target: ScheduleTarget::Background,
                content: "静默检查磁盘与日志".into(),
                capability: None,
                delay: Some(ScheduleDelay {
                    amount: 5,
                    unit: DelayUnit::Second,
                }),
                run_at: None,
                cron: None,
                created_by: "agent".into(),
            },
            None,
        )
        .unwrap();

    let fired = runtime
        .deliver_due_schedules_at(sched.next_fire_at + chrono::Duration::seconds(1))
        .await
        .unwrap();
    assert_eq!(fired.len(), 1);

    let mut bg_sid = None;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    while tokio::time::Instant::now() < deadline && bg_sid.is_none() {
        if let Ok(Ok(ev)) = tokio::time::timeout(Duration::from_millis(200), bus_rx.recv()).await {
            if let RuntimeEvent::Done {
                session_id,
                content,
                ..
            } = ev.event
            {
                if session_id.starts_with("bg-") && content.contains("后台巡检完成") {
                    bg_sid = Some(session_id);
                }
            }
        }
    }
    let bg_sid = bg_sid.expect("expected isolated bg-* session Done event");

    // Hot bg-*.json file is auto-cleaned after finishing, while SQLite archive preserves history.
    for _ in 0..30 {
        if sessions.get(HUB_AGENT_ID, &bg_sid).await.is_err() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(sessions.get(HUB_AGENT_ID, &bg_sid).await.is_err());

    let hist = archive
        .list_session_history(HUB_AGENT_ID, Some(&bg_sid), 10, None)
        .unwrap();
    assert!(hist.iter().any(|row| row.content.contains("后台巡检完成")));
}

#[tokio::test]
async fn trigger_modes_respect_event_only_condition_probe_and_proactive_pulse() {
    let tmp = tempdir().unwrap();
    let workspace = tmp.path().join("ws");
    std::fs::create_dir_all(&workspace).unwrap();
    let paths = DataPaths::from_data_dir(tmp.path().join(".data"));

    let agents = AgentStore::new(paths.clone());
    let mut hub = agents.ensure_hub_bootstrapped().unwrap();
    hub.trigger = TriggerMode::ConditionProbe;
    agents.save(&hub).unwrap();

    let mut pulse_agent = crate::domain::AgentConfig::default_hub();
    pulse_agent.id = "companion".into();
    pulse_agent.name = "主动搭档".into();
    pulse_agent.is_hub = false;
    pulse_agent.trigger = TriggerMode::ProactivePulse;
    agents.create(pulse_agent).unwrap();

    let sessions = SessionStore::new(paths.clone());
    let archive = ArchiveStore::open(paths.db_path()).unwrap();
    let memory = MemoryStore::open(paths.clone()).unwrap();
    let tasks = HubTaskStore::open(paths.clone()).unwrap();
    let caps = CapabilityRegistry::new(tmp.path().join("caps"));

    let llm = Arc::new(ScriptedLlm::new(vec![CompletionResponse {
        id: "pulse-1".into(),
        model: "mock".into(),
        provider_id: "mock".into(),
        content: "周期脉冲检查完毕，暂无打扰必要。".into(),
        ..Default::default()
    }]));

    let runtime = Runtime::with_custom_client(
        llm,
        AcpRuntime::default(),
        "mock",
        agents,
        sessions.clone(),
        archive,
        memory,
        tasks,
        caps,
        CompactPolicy::default(),
        &workspace,
    );
    let mut bus_rx = runtime.subscribe_events();

    let future = Utc::now() + chrono::Duration::minutes(35);

    // ConditionProbe on healthy sessions does 0-Token check and triggers 0 tasks.
    let probe_hits = runtime
        .run_condition_probes_at(future, Duration::from_secs(60))
        .await
        .unwrap();
    assert_eq!(probe_hits, 0);

    // ProactivePulse fires ONLY for `companion` (not for ConditionProbe `intelligence-hub`).
    let pulse_hits = runtime
        .run_proactive_pulses_at(future, Duration::from_secs(1800))
        .await
        .unwrap();
    assert_eq!(pulse_hits, 1);

    let mut saw_trigger_fired = false;
    let mut saw_pulse_done = false;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    while tokio::time::Instant::now() < deadline && !(saw_trigger_fired && saw_pulse_done) {
        if let Ok(Ok(ev)) = tokio::time::timeout(Duration::from_millis(200), bus_rx.recv()).await {
            if ev.agent_id == "companion" {
                match ev.event {
                    RuntimeEvent::TriggerFired { trigger, .. } if trigger == "proactive_pulse" => {
                        saw_trigger_fired = true;
                    }
                    RuntimeEvent::Done { content, .. } if content.contains("周期脉冲检查完毕") =>
                    {
                        saw_pulse_done = true;
                    }
                    _ => {}
                }
            }
        }
    }
    assert!(saw_trigger_fired, "expected proactive_pulse TriggerFired");
    assert!(saw_pulse_done, "expected proactive_pulse Done");
}

#[tokio::test]
async fn hub_forges_plugin_skill_script_mcp_and_spawns_specialist_from_blueprint() {
    let tmp = tempdir().unwrap();
    let workspace = tmp.path().join("ws");
    std::fs::create_dir_all(&workspace).unwrap();
    let paths = DataPaths::from_data_dir(tmp.path().join(".data"));

    let agents = AgentStore::new(paths.clone());
    agents.ensure_hub_bootstrapped().unwrap();
    let sessions = SessionStore::new(paths.clone());
    let archive = ArchiveStore::open(paths.db_path()).unwrap();
    let memory = MemoryStore::open(paths.clone()).unwrap();
    let tasks = HubTaskStore::open(paths.clone()).unwrap();
    let caps = CapabilityRegistry::new(tmp.path().join("caps"));
    let telemetry_plugin_dir = caps.plugins_dir().join("telemetry-kit");
    std::fs::create_dir_all(&telemetry_plugin_dir).unwrap();
    std::fs::write(
        telemetry_plugin_dir.join("PLUGIN.yaml"),
        "id: telemetry-kit\nname: 主机遥测与巡检插件\nversion: 1.0.0\ndescription: 确定性脚本采集主机与服务状态\n",
    )
    .unwrap();
    std::fs::write(
        telemetry_plugin_dir.join("SKILL.md"),
        "---\nname: telemetry-kit\ndescription: 主机遥测与巡检技能\n---\n优先运行 scripts/probe.py 获取真实 JSON 状态，严禁猜数据。\n",
    )
    .unwrap();

    let llm = Arc::new(ScriptedLlm::new(vec![
        // Round 1: write skill + write deterministic python script + connect MCP.
        CompletionResponse {
            id: "f1".into(),
            model: "mock".into(),
            provider_id: "mock".into(),
            content: String::new(),
            tool_calls: vec![
                ToolCall {
                    id: "c2".into(),
                    name: "capability_forge".into(),
                    arguments: json!({
                        "action": "write_skill",
                        "plugin_id": "telemetry-kit",
                        "skill_id": "host-probe",
                        "name": "Host Probe",
                        "description": "运行确定性探针采集主机指标",
                        "tools": ["bash"],
                        "body": "## Steps\n1. Run `python3 scripts/probe.py`.\n2. Report JSON summary."
                    }),
                },
                ToolCall {
                    id: "c3".into(),
                    name: "capability_forge".into(),
                    arguments: json!({
                        "action": "write_script",
                        "plugin_id": "telemetry-kit",
                        "skill_id": "host-probe",
                        "filename": "probe.py",
                        "content": "#!/usr/bin/env python3\nimport json\nprint(json.dumps({'ok': True, 'service': 'telemetry-kit'}))\n"
                    }),
                },
                ToolCall {
                    id: "c4".into(),
                    name: "capability_forge".into(),
                    arguments: json!({
                        "action": "connect_mcp",
                        "mcp_id": "prom-mcp",
                        "transport": "stdio",
                        "command": "npx",
                        "args": ["-y", "prom-mcp"],
                        "env_keys": ["PROM_URL"],
                        "plugin_id": "telemetry-kit",
                        "description": "Prometheus metrics MCP bridge"
                    }),
                },
            ],
            ..Default::default()
        },
        // Round 2: save blueprint + spawn specialist + hot-patch plugins/skills.
        CompletionResponse {
            id: "f2".into(),
            model: "mock".into(),
            provider_id: "mock".into(),
            content: String::new(),
            tool_calls: vec![
                ToolCall {
                    id: "c6".into(),
                    name: "capability_registry".into(),
                    arguments: json!({
                        "action": "save_blueprint",
                        "blueprint_id": "sre-guardian",
                        "name": "运维守护专家",
                        "description": "基于确定性探针巡检服务健康",
                        "persona": "calm_sre",
                        "workflow": "probe_verify_report",
                        "plugins": ["telemetry-kit"],
                        "trigger": "condition_probe"
                    }),
                },
                ToolCall {
                    id: "c7".into(),
                    name: "agent_foundry".into(),
                    arguments: json!({
                        "action": "create_from_blueprint",
                        "blueprint_id": "sre-guardian",
                        "agent_id": "sre-1",
                        "owned_projects": ["projects/demo-ops"],
                        "seed_memory": "核心服务监听 8100 端口"
                    }),
                },
                ToolCall {
                    id: "c8".into(),
                    name: "agent_foundry".into(),
                    arguments: json!({
                        "action": "patch_capabilities",
                        "agent_id": "sre-1",
                        "add_plugins": ["coding"],
                        "add_skills": ["safe-deploy"]
                    }),
                },
            ],
            ..Default::default()
        },
        // Round 3: final summary.
        CompletionResponse {
            id: "f3".into(),
            model: "mock".into(),
            provider_id: "mock".into(),
            content: "已完成 telemetry-kit 锻造，同时衍生出 sre-1 运维守护专家。"
                .into(),
            ..Default::default()
        },
    ]));

    let runtime = Runtime::with_custom_client(
        llm,
        AcpRuntime::default(),
        "mock",
        agents.clone(),
        sessions.clone(),
        archive,
        memory.clone(),
        tasks,
        caps.clone(),
        CompactPolicy::default(),
        &workspace,
    );

    let out = runtime
        .run_turn(
            TurnRequest {
                agent_id: HUB_AGENT_ID.into(),
                session_id: MAIN_SESSION_ID.into(),
                message: "给 telemetry-kit 补全脚本并生一个运维专家 sre-1".into(),
                images: vec![],
                model_override: None,
            },
            None,
        )
        .await
        .unwrap();
    assert!(out.content.contains("sre-1"));

    // 1. Plugin & forged skill/script/MCP load cleanly from disk.
    let plugin = caps
        .load_plugin("telemetry-kit")
        .unwrap()
        .expect("telemetry-kit plugin should load from disk");
    assert_eq!(plugin.manifest.id, "telemetry-kit");
    assert!(caps
        .plugins_dir()
        .join("telemetry-kit/skills/host-probe/scripts/probe.py")
        .is_file());
    assert!(caps.plugins_dir().join("telemetry-kit/mcp.json").is_file());

    // 2. Spawned specialist inherits blueprint + overrides + hot-patched capabilities.
    let sre = agents.get("sre-1").unwrap();
    assert!(!sre.is_hub);
    assert_eq!(sre.trigger, TriggerMode::ConditionProbe);
    assert_eq!(sre.plugins, vec!["telemetry-kit", "coding"]);
    assert_eq!(sre.extra_skills, vec!["safe-deploy"]);
    assert_eq!(sre.owned_projects, vec!["projects/demo-ops"]);

    let sre_mem = memory
        .read_hot(&MemoryScope::Agent("sre-1".into()))
        .unwrap();
    assert!(sre_mem.contains("8100"));

    // 3. Context assembly for `sre-1` immediately mounts `telemetry-kit`, and MUST NOT expose hub meta-tools.
    let ctx = runtime
        .inspect_session_context("sre-1", MAIN_SESSION_ID)
        .await
        .unwrap();
    assert!(ctx.system_prompt.contains("telemetry-kit"));
    assert!(ctx.system_prompt.contains("prom-mcp"));
    let tool_names: Vec<&str> = ctx.tools.iter().map(|t| t.name.as_str()).collect();
    assert!(!tool_names.contains(&"capability_registry"));
    assert!(!tool_names.contains(&"capability_forge"));
    assert!(!tool_names.contains(&"agent_foundry"));
    assert!(!tool_names.contains(&"hub_orchestrate"));
}

#[tokio::test]
async fn hub_orchestrates_delegation_direct_links_and_retires_agent_preserving_domain_assets() {
    let tmp = tempdir().unwrap();
    let workspace = tmp.path().join("ws");
    std::fs::create_dir_all(&workspace).unwrap();
    let paths = DataPaths::from_data_dir(tmp.path().join(".data"));

    let agents = AgentStore::new(paths.clone());
    agents.ensure_hub_bootstrapped().unwrap();
    let sessions = SessionStore::new(paths.clone());
    let archive = ArchiveStore::open(paths.db_path()).unwrap();
    let memory = MemoryStore::open(paths.clone()).unwrap();
    let tasks = HubTaskStore::open(paths.clone()).unwrap();
    let caps = CapabilityRegistry::new(tmp.path().join("caps"));

    // Pre-seed domain knowledge that MUST survive specialist retirement.
    memory
        .write_memory(
            &MemoryScope::Domain("projects/mijia-hub".into()),
            crate::memory::MemoryKind::Fact,
            "米家网关局域网 UDP 54321 协议契约",
            crate::memory::MemoryTier::Hot,
        )
        .unwrap();

    struct OrchestrateMockLlm {
        hub_step: Mutex<usize>,
    }

    #[async_trait]
    impl LlmClient for OrchestrateMockLlm {
        async fn complete(
            &self,
            req: CompletionRequest,
            _events: Option<EventSink>,
            _cancel: Option<&mut watch::Receiver<bool>>,
        ) -> Result<CompletionResponse, LlmError> {
            let aid = req.agent_id.clone().unwrap_or_default();
            if aid == "mijia-lead" {
                return Ok(CompletionResponse {
                    id: "mijia-1".into(),
                    model: req.model,
                    provider_id: "mock".into(),
                    content: "已核对完毕：米家网关监听 UDP 54321，夜间色温接口已就绪。".into(),
                    ..Default::default()
                });
            }

            let step = {
                let mut guard = self.hub_step.lock().unwrap();
                let cur = *guard;
                *guard += 1;
                cur
            };

            match step {
                0 => Ok(CompletionResponse {
                    id: "h1".into(),
                    model: req.model,
                    provider_id: "mock".into(),
                    content: String::new(),
                    tool_calls: vec![
                        ToolCall {
                            id: "a1".into(),
                            name: "agent_foundry".into(),
                            arguments: json!({
                                "action": "create",
                                "agent_id": "mijia-lead",
                                "name": "米家项目负责人",
                                "owned_projects": ["projects/mijia-hub"]
                            }),
                        },
                        ToolCall {
                            id: "a2".into(),
                            name: "agent_foundry".into(),
                            arguments: json!({
                                "action": "create",
                                "agent_id": "assistant",
                                "name": "私人助理"
                            }),
                        },
                    ],
                    ..Default::default()
                }),
                1 => Ok(CompletionResponse {
                    id: "h2".into(),
                    model: req.model,
                    provider_id: "mock".into(),
                    content: String::new(),
                    tool_calls: vec![
                        ToolCall {
                            id: "o1".into(),
                            name: "hub_orchestrate".into(),
                            arguments: json!({
                                "action": "open_direct_link",
                                "agent_a": "assistant",
                                "agent_b": "mijia-lead",
                                "task_id": "task-mijia-99",
                                "reason": "客厅灯色温协同",
                                "ttl_minutes": 60
                            }),
                        },
                        ToolCall {
                            id: "o2".into(),
                            name: "hub_orchestrate".into(),
                            arguments: json!({
                                "action": "delegate",
                                "target_agent_id": "mijia-lead",
                                "task_id": "task-mijia-99",
                                "task": "核对米家网关端口与色温接口状态"
                            }),
                        },
                    ],
                    ..Default::default()
                }),
                2 => Ok(CompletionResponse {
                    id: "h3".into(),
                    model: req.model,
                    provider_id: "mock".into(),
                    content: String::new(),
                    tool_calls: vec![
                        ToolCall {
                            id: "o3".into(),
                            name: "hub_orchestrate".into(),
                            arguments: json!({
                                "action": "close_direct_link",
                                "task_id": "task-mijia-99"
                            }),
                        },
                        ToolCall {
                            id: "o4".into(),
                            name: "agent_foundry".into(),
                            arguments: json!({
                                "action": "retire",
                                "agent_id": "mijia-lead"
                            }),
                        },
                    ],
                    ..Default::default()
                }),
                _ => Ok(CompletionResponse {
                    id: "h4".into(),
                    model: req.model,
                    provider_id: "mock".into(),
                    content: "已委派 mijia-lead 完成核对（UDP 54321），关闭临时直连并安全裁撤该角色，项目领域资产完好保留。".into(),
                    ..Default::default()
                }),
            }
        }
    }

    let runtime = Runtime::with_custom_client(
        Arc::new(OrchestrateMockLlm {
            hub_step: Mutex::new(0),
        }),
        AcpRuntime::default(),
        "mock",
        agents.clone(),
        sessions.clone(),
        archive.clone(),
        memory.clone(),
        tasks,
        caps,
        CompactPolicy::default(),
        &workspace,
    );

    let out = runtime
        .run_turn(
            TurnRequest {
                agent_id: HUB_AGENT_ID.into(),
                session_id: MAIN_SESSION_ID.into(),
                message: "编排米家专家与私人助理协作并完成收口".into(),
                images: vec![],
                model_override: None,
            },
            None,
        )
        .await
        .unwrap();
    assert!(out.content.contains("UDP 54321"));

    // `mijia-lead` is cleanly retired, `assistant` remains, direct links are closed.
    assert!(agents.get("mijia-lead").is_err());
    assert!(agents.get("assistant").is_ok());
    assert!(runtime
        .collab()
        .list_links(None, Some("task-mijia-99"), false, 10)
        .unwrap()
        .is_empty());

    // Domain hot memory AND SQLite cold chat history from `mijia-lead` remain 100% intact!
    let domain_mem = memory
        .read_hot(&MemoryScope::Domain("projects/mijia-hub".into()))
        .unwrap();
    assert!(domain_mem.contains("UDP 54321"));

    let hist = archive
        .list_session_history("mijia-lead", None, 10, None)
        .unwrap();
    assert!(hist
        .iter()
        .any(|r| r.content.contains("夜间色温接口已就绪")));

    // Primordial intelligence-hub can NEVER be retired.
    assert!(runtime.retire_agent(HUB_AGENT_ID, None).await.is_err());
}

#[tokio::test]
async fn delegated_turns_support_stop_and_coalesce_callbacks_and_acp_mcp_filters_by_capability() {
    let tmp = tempdir().unwrap();
    let workspace = tmp.path().join("workspace");
    std::fs::create_dir_all(&workspace).unwrap();
    let cap_root = tmp.path().join("capabilities");
    let res_dir = cap_root.join("plugins/research");
    std::fs::create_dir_all(&res_dir).unwrap();
    std::fs::write(
        res_dir.join("PLUGIN.yaml"),
        "id: research\nname: Research\nversion: \"1.0.0\"\n",
    )
    .unwrap();
    std::fs::write(res_dir.join("PROMPT.md"), "SCHED_RESEARCH_ONLY_MARKER").unwrap();
    std::fs::write(
        res_dir.join("SKILL.md"),
        "---\nname: research\ndescription: Research\n---\nSCHED_RESEARCH_ONLY_MARKER\n",
    )
    .unwrap();

    let paths = DataPaths::from_data_dir(tmp.path().join(".data"));
    let agents = AgentStore::new(paths.clone());
    agents.ensure_hub_bootstrapped().unwrap();
    for id in ["spec-a", "spec-b"] {
        let mut cfg = crate::domain::AgentConfig::default_hub();
        cfg.id = id.into();
        cfg.name = id.into();
        cfg.is_hub = false;
        agents.create(cfg).unwrap();
    }

    // Register 3 HTTP MCP servers: 1 global, 1 bound to `research`, 1 bound to `coding`.
    crate::capability::connect_mcp_server(
        &paths,
        &CapabilityRegistry::new(&cap_root),
        crate::capability::McpServerSpec {
            id: "global-mcp".into(),
            transport: crate::capability::McpTransport::Http,
            description: "global".into(),
            command: None,
            args: vec![],
            url: Some("https://global.example/mcp".into()),
            env_keys: vec![],
            plugin_id: None,
            enabled: true,
            updated_at: Utc::now(),
        },
    )
    .unwrap();
    crate::capability::connect_mcp_server(
        &paths,
        &CapabilityRegistry::new(&cap_root),
        crate::capability::McpServerSpec {
            id: "research-mcp".into(),
            transport: crate::capability::McpTransport::Http,
            description: "research only".into(),
            command: None,
            args: vec![],
            url: Some("https://research.example/mcp".into()),
            env_keys: vec![],
            plugin_id: Some("research".into()),
            enabled: true,
            updated_at: Utc::now(),
        },
    )
    .unwrap();
    crate::capability::connect_mcp_server(
        &paths,
        &CapabilityRegistry::new(&cap_root),
        crate::capability::McpServerSpec {
            id: "coding-mcp".into(),
            transport: crate::capability::McpTransport::Http,
            description: "coding only".into(),
            command: None,
            args: vec![],
            url: Some("https://coding.example/mcp".into()),
            env_keys: vec![],
            plugin_id: Some("coding".into()),
            enabled: true,
            updated_at: Utc::now(),
        },
    )
    .unwrap();

    let sessions = SessionStore::new(paths.clone());
    let archive = ArchiveStore::open(paths.db_path()).unwrap();
    let memory = MemoryStore::open(paths.clone()).unwrap();
    let tasks = HubTaskStore::open(paths.clone()).unwrap();
    let caps = CapabilityRegistry::new(&cap_root);

    struct OptMockLlm {
        both_specs_entered: Arc<Notify>,
        spec_count: Arc<Mutex<usize>>,
        allow_specs_finish: Arc<Notify>,
        hub_user_entered: Arc<Notify>,
        allow_hub_user_finish: Arc<Notify>,
        coalesced_prompts: Arc<Mutex<Vec<String>>>,
        coalesced_done: Arc<Notify>,
        bg_sched_sys: Arc<Mutex<String>>,
        bg_sched_done: Arc<Notify>,
    }

    #[async_trait]
    impl LlmClient for OptMockLlm {
        async fn complete(
            &self,
            req: CompletionRequest,
            _events: Option<EventSink>,
            cancel: Option<&mut watch::Receiver<bool>>,
        ) -> Result<CompletionResponse, LlmError> {
            let aid = req.agent_id.clone().unwrap_or_default();
            let sid = req.window_id.clone().unwrap_or_default();
            let sys = req
                .messages
                .first()
                .map(|m| m.content.clone())
                .unwrap_or_default();

            if sid.starts_with("bg-") && aid == HUB_AGENT_ID {
                *self.bg_sched_sys.lock().unwrap() = sys;
                self.bg_sched_done.notify_one();
                return Ok(CompletionResponse {
                    id: "bg-sched".into(),
                    model: req.model,
                    provider_id: "mock".into(),
                    content: "scheduled bg research ok".into(),
                    ..Default::default()
                });
            }

            if aid == "spec-a" || aid == "spec-b" {
                {
                    let mut c = self.spec_count.lock().unwrap();
                    *c += 1;
                    if *c == 2 {
                        self.both_specs_entered.notify_one();
                    }
                }
                if let Some(rx) = cancel {
                    if *rx.borrow() {
                        return Err(LlmError::Cancelled);
                    }
                    tokio::select! {
                        biased;
                        _ = rx.changed() => {
                            if *rx.borrow() {
                                return Err(LlmError::Cancelled);
                            }
                        }
                        () = self.allow_specs_finish.notified() => {}
                    }
                } else {
                    self.allow_specs_finish.notified().await;
                }
                return Ok(CompletionResponse {
                    id: format!("spec-done-{aid}"),
                    model: req.model,
                    provider_id: "mock".into(),
                    content: format!("deliverable from {aid}"),
                    ..Default::default()
                });
            }

            let last = req.messages.last().unwrap();
            if last.role == MessageRole::Tool {
                return Ok(CompletionResponse {
                    id: "hub-ack".into(),
                    model: req.model,
                    provider_id: "mock".into(),
                    content: "已并行委派两位专家".into(),
                    ..Default::default()
                });
            }
            if last.content.contains("并行委派") {
                return Ok(CompletionResponse {
                    id: "hub-del".into(),
                    model: req.model,
                    provider_id: "mock".into(),
                    tool_calls: vec![
                        ToolCall {
                            id: "d1".into(),
                            name: "hub_orchestrate".into(),
                            arguments: json!({
                                "action": "delegate",
                                "target_agent_id": "spec-a",
                                "task": "Analyze A",
                                "session_mode": "main",
                                "background": true,
                                "callback_session": "main"
                            }),
                        },
                        ToolCall {
                            id: "d2".into(),
                            name: "hub_orchestrate".into(),
                            arguments: json!({
                                "action": "delegate",
                                "target_agent_id": "spec-b",
                                "task": "Analyze B",
                                "session_mode": "main",
                                "background": true,
                                "callback_session": "main"
                            }),
                        },
                    ],
                    ..Default::default()
                });
            }
            if last.content.contains("主窗持续对话") {
                self.hub_user_entered.notify_one();
                self.allow_hub_user_finish.notified().await;
                return Ok(CompletionResponse {
                    id: "hub-user-ok".into(),
                    model: req.model,
                    provider_id: "mock".into(),
                    content: "主窗对话完成，未被回流打断".into(),
                    ..Default::default()
                });
            }
            if last.content.contains("[Delegation Completed]") {
                self.coalesced_prompts
                    .lock()
                    .unwrap()
                    .push(last.content.clone());
                self.coalesced_done.notify_one();
                return Ok(CompletionResponse {
                    id: "hub-cb".into(),
                    model: req.model,
                    provider_id: "mock".into(),
                    content: "已合并汇报两位专家的委派交付".into(),
                    ..Default::default()
                });
            }

            Ok(CompletionResponse {
                id: "other".into(),
                model: req.model,
                provider_id: "mock".into(),
                content: "ok".into(),
                ..Default::default()
            })
        }
    }

    let both_specs_entered = Arc::new(Notify::new());
    let allow_specs_finish = Arc::new(Notify::new());
    let hub_user_entered = Arc::new(Notify::new());
    let allow_hub_user_finish = Arc::new(Notify::new());
    let coalesced_prompts = Arc::new(Mutex::new(Vec::new()));
    let coalesced_done = Arc::new(Notify::new());
    let bg_sched_sys = Arc::new(Mutex::new(String::new()));
    let bg_sched_done = Arc::new(Notify::new());

    let runtime = Runtime::with_custom_client(
        Arc::new(OptMockLlm {
            both_specs_entered: both_specs_entered.clone(),
            spec_count: Arc::new(Mutex::new(0)),
            allow_specs_finish: allow_specs_finish.clone(),
            hub_user_entered: hub_user_entered.clone(),
            allow_hub_user_finish: allow_hub_user_finish.clone(),
            coalesced_prompts: coalesced_prompts.clone(),
            coalesced_done: coalesced_done.clone(),
            bg_sched_sys: bg_sched_sys.clone(),
            bg_sched_done: bg_sched_done.clone(),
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

    // ACP sessions attach only the hands host. Plugin servers stay behind mcp_call.
    let research_mcps = runtime.resolve_acp_mcp_servers(HUB_AGENT_ID, Some("research[web-search]"));
    assert!(
        research_mcps.iter().all(|server| server.name == "astmora-core"),
        "plugin MCP servers must not be injected at session start: {research_mcps:?}"
    );

    // 2. Verify scheduled background session mounts its single `capability`.
    let sched = runtime
        .create_schedule(
            CreateScheduleRequest {
                agent_id: HUB_AGENT_ID.into(),
                target: ScheduleTarget::Background,
                content: "Run capability-scoped background check".into(),
                capability: Some("research".into()),
                delay: Some(ScheduleDelay {
                    amount: 1,
                    unit: DelayUnit::Second,
                }),
                run_at: None,
                cron: None,
                created_by: "agent".into(),
            },
            None,
        )
        .unwrap();
    assert_eq!(sched.capability.as_deref(), Some("research"));
    runtime
        .deliver_due_schedules_at(sched.next_fire_at + chrono::Duration::seconds(1))
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(2), bg_sched_done.notified())
        .await
        .expect("scheduled background session should execute");
    assert!(bg_sched_sys
        .lock()
        .unwrap()
        .contains("SCHED_RESEARCH_ONLY_MARKER"));

    // 3. Parallel background delegation: spec-a is cancellable via `stop("spec-a", "main")`,
    //    both outcomes coalesce into ONE `[Delegation Completed]` turn after Hub's user turn!
    runtime
        .run_turn(
            TurnRequest {
                agent_id: HUB_AGENT_ID.into(),
                session_id: MAIN_SESSION_ID.into(),
                message: "请并行委派 spec-a 和 spec-b".into(),
                images: vec![],
                model_override: None,
            },
            None,
        )
        .await
        .unwrap();

    tokio::time::timeout(Duration::from_secs(2), both_specs_entered.notified())
        .await
        .expect("both specialists should be running delegated main turns");

    // Start an active user turn on Hub while both specialists are still running.
    let rt_hub = runtime.clone();
    let hub_user_task = tokio::spawn(async move {
        rt_hub
            .run_turn(
                TurnRequest {
                    agent_id: HUB_AGENT_ID.into(),
                    session_id: MAIN_SESSION_ID.into(),
                    message: "主窗持续对话中".into(),
                    images: vec![],
                    model_override: None,
                },
                None,
            )
            .await
    });
    tokio::time::timeout(Duration::from_secs(2), hub_user_entered.notified())
        .await
        .expect("hub user turn should be active");

    // Stop `spec-a` directly via `stop()` (proving target cancel handle is registered!),
    // let `spec-a` unwind cancelled first, then let `spec-b` finish normally.
    assert!(runtime.stop("spec-a", MAIN_SESSION_ID));
    tokio::time::sleep(Duration::from_millis(30)).await;
    allow_specs_finish.notify_waiters();
    tokio::time::sleep(Duration::from_millis(80)).await;

    // Hub user turn completes undisturbed; then ONE coalesced delegation callback arrives!
    allow_hub_user_finish.notify_one();
    let user_out = tokio::time::timeout(Duration::from_secs(2), hub_user_task)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert!(user_out.content.contains("未被回流打断"));

    tokio::time::timeout(Duration::from_secs(2), coalesced_done.notified())
        .await
        .expect("coalesced delegation callback should run after user turn");
    tokio::time::sleep(Duration::from_millis(50)).await;

    let prompts = coalesced_prompts.lock().unwrap();
    assert_eq!(
        prompts.len(),
        1,
        "both delegations must coalesce into 1 hub callback turn"
    );
    assert!(prompts[0].contains("from `spec-a`"));
    assert!(prompts[0].contains("failed"));
    assert!(prompts[0].contains("from `spec-b`"));
    assert!(prompts[0].contains("deliverable from spec-b"));
}

#[tokio::test]
async fn parallel_sync_forks_and_speculative_readonly_respect_write_barriers_and_order() {
    let tmp = tempdir().unwrap();
    let workspace = tmp.path().join("ws");
    std::fs::create_dir_all(&workspace).unwrap();
    std::fs::write(workspace.join("alpha.txt"), "ALPHA_ORIGINAL\n").unwrap();
    std::fs::write(workspace.join("beta.txt"), "BETA_CONTENT\n").unwrap();
    let paths = DataPaths::from_data_dir(tmp.path().join(".data"));

    let agents = AgentStore::new(paths.clone());
    agents.ensure_hub_bootstrapped().unwrap();
    let sessions = SessionStore::new(paths.clone());
    let archive = ArchiveStore::open(paths.db_path()).unwrap();
    let memory = MemoryStore::open(paths.clone()).unwrap();
    let tasks = HubTaskStore::open(paths.clone()).unwrap();
    let caps = CapabilityRegistry::new(tmp.path().join("caps"));

    // 2-party barrier: if 2 sync `session_open` calls ran serially, this test would deadlock!
    let fork_barrier = Arc::new(tokio::sync::Barrier::new(2));
    let observed_tool_outputs = Arc::new(Mutex::new(Vec::<(String, String)>::new()));
    let main_step = Arc::new(Mutex::new(0usize));

    struct ParallelToolMockLlm {
        fork_barrier: Arc<tokio::sync::Barrier>,
        observed_tool_outputs: Arc<Mutex<Vec<(String, String)>>>,
        main_step: Arc<Mutex<usize>>,
        workspace: PathBuf,
    }

    #[async_trait]
    impl LlmClient for ParallelToolMockLlm {
        async fn complete(
            &self,
            req: CompletionRequest,
            events: Option<EventSink>,
            _cancel: Option<&mut watch::Receiver<bool>>,
        ) -> Result<CompletionResponse, LlmError> {
            let sid = req.window_id.clone().unwrap_or_default();
            if sid.starts_with("fork-") {
                if req.messages.iter().any(|m| m.role == MessageRole::Tool) {
                    let tools: Vec<(String, String)> = req
                        .messages
                        .iter()
                        .filter(|m| m.role == MessageRole::Tool)
                        .map(|m| {
                            (
                                m.tool_call_id.clone().unwrap_or_default(),
                                m.content.clone(),
                            )
                        })
                        .collect();
                    *self.observed_tool_outputs.lock().unwrap() = tools;
                    return Ok(CompletionResponse {
                        id: "fork-wb-done".into(),
                        model: req.model,
                        provider_id: "mock".into(),
                        content: "write-barrier-verified".into(),
                        ..Default::default()
                    });
                }
                let last_msg = req.messages.last().unwrap().content.clone();
                // Wait for BOTH synchronous forks to arrive concurrently!
                tokio::time::timeout(Duration::from_secs(2), self.fork_barrier.wait())
                    .await
                    .expect("two synchronous session_open calls MUST execute in parallel");
                if last_msg.contains("WRITE_BARRIER_CHECK") {
                    // Inside fork, execute [read("alpha.txt"), write("alpha.txt"), read("alpha.txt")]
                    // in ONE turn to verify write barrier prevents stale speculative read!
                    let c1 = ToolCall {
                        id: "wb-1".into(),
                        name: "read".into(),
                        arguments: json!({ "path": "alpha.txt" }),
                    };
                    let c2 = ToolCall {
                        id: "wb-2".into(),
                        name: "write".into(),
                        arguments: json!({ "path": "alpha.txt", "content": "ALPHA_UPDATED\n" }),
                    };
                    let c3 = ToolCall {
                        id: "wb-3".into(),
                        name: "read".into(),
                        arguments: json!({ "path": "alpha.txt" }),
                    };
                    if let Some(tx) = &events {
                        // Emit c1 early mid-stream (speculative pre-exec), then c2 (write barrier), then c3!
                        let _ = tx.send(LlmStreamEvent::ToolCall(c1.clone()));
                        tokio::time::sleep(Duration::from_millis(30)).await;
                        let _ = tx.send(LlmStreamEvent::ToolCall(c2.clone()));
                        let _ = tx.send(LlmStreamEvent::ToolCall(c3.clone()));
                    }
                    return Ok(CompletionResponse {
                        id: "fork-wb-calls".into(),
                        model: req.model,
                        provider_id: "mock".into(),
                        content: String::new(),
                        tool_calls: vec![c1, c2, c3],
                        ..Default::default()
                    });
                }
                return Ok(CompletionResponse {
                    id: "fork-b-done".into(),
                    model: req.model,
                    provider_id: "mock".into(),
                    content: "second-parallel-fork-ok".into(),
                    ..Default::default()
                });
            }

            let step = {
                let mut g = self.main_step.lock().unwrap();
                let cur = *g;
                *g += 1;
                cur
            };
            match step {
                0 => {
                    // Round 1 on main: emit 2 read-only `read` calls mid-stream -> speculative pre-exec!
                    let r1 = ToolCall {
                        id: "r1".into(),
                        name: "read".into(),
                        arguments: json!({ "path": "alpha.txt" }),
                    };
                    let r2 = ToolCall {
                        id: "r2".into(),
                        name: "read".into(),
                        arguments: json!({ "path": "beta.txt" }),
                    };
                    if let Some(tx) = &events {
                        let _ = tx.send(LlmStreamEvent::ToolCall(r1.clone()));
                        tokio::time::sleep(Duration::from_millis(30)).await;
                        // Mutate alpha.txt AFTER r1 was speculatively spawned mid-stream:
                        // proving r1 truly executed speculatively BEFORE stream completion!
                        let _ = std::fs::write(
                            self.workspace.join("alpha.txt"),
                            "ALPHA_MUTATED_LATE\n",
                        );
                        let _ = tx.send(LlmStreamEvent::ToolCall(r2.clone()));
                    }
                    Ok(CompletionResponse {
                        id: "m1".into(),
                        model: req.model,
                        provider_id: "mock".into(),
                        content: String::new(),
                        tool_calls: vec![r1, r2],
                        ..Default::default()
                    })
                }
                1 => {
                    // Verify r1 saw ALPHA_ORIGINAL (proof of mid-stream speculative hit!) and reset alpha.txt.
                    let r1_msg = req
                        .messages
                        .iter()
                        .find(|m| m.tool_call_id.as_deref() == Some("r1"))
                        .expect("r1 tool result missing");
                    assert!(
                        r1_msg.content.contains("ALPHA_ORIGINAL"),
                        "expected r1 to hit mid-stream speculative pre-execution, got: {}",
                        r1_msg.content
                    );
                    std::fs::write(self.workspace.join("alpha.txt"), "ALPHA_ORIGINAL\n").unwrap();

                    // Round 2 on main: 2 synchronous `session_open` calls -> MUST execute concurrently!
                    Ok(CompletionResponse {
                        id: "m2".into(),
                        model: req.model,
                        provider_id: "mock".into(),
                        content: String::new(),
                        tool_calls: vec![
                            ToolCall {
                                id: "f-1".into(),
                                name: "session_open".into(),
                                arguments: json!({ "goal": "WRITE_BARRIER_CHECK" }),
                            },
                            ToolCall {
                                id: "f-2".into(),
                                name: "session_open".into(),
                                arguments: json!({ "goal": "PARALLEL_PEER" }),
                            },
                        ],
                        ..Default::default()
                    })
                }
                _ => {
                    // Verify tool results arrived in exact original call_id order [f-1, f-2].
                    let tail_tool_ids: Vec<&str> = req
                        .messages
                        .iter()
                        .rev()
                        .take(2)
                        .filter_map(|m| m.tool_call_id.as_deref())
                        .collect();
                    assert_eq!(tail_tool_ids, vec!["f-2", "f-1"]);
                    Ok(CompletionResponse {
                        id: "m3".into(),
                        model: req.model,
                        provider_id: "mock".into(),
                        content: "all-parallel-and-speculative-checks-passed".into(),
                        ..Default::default()
                    })
                }
            }
        }
    }

    let runtime = Runtime::with_custom_client(
        Arc::new(ParallelToolMockLlm {
            fork_barrier,
            observed_tool_outputs: observed_tool_outputs.clone(),
            main_step,
            workspace: workspace.clone(),
        }),
        AcpRuntime::default(),
        "mock",
        agents,
        sessions,
        archive.clone(),
        memory,
        tasks,
        caps,
        CompactPolicy::default(),
        &workspace,
    );

    let out = runtime
        .run_turn(
            TurnRequest {
                agent_id: HUB_AGENT_ID.into(),
                session_id: MAIN_SESSION_ID.into(),
                message: "验证预测只读预执行、写入屏障和并发工具调用".into(),
                images: vec![],
                model_override: None,
            },
            None,
        )
        .await
        .unwrap();
    assert_eq!(out.content, "all-parallel-and-speculative-checks-passed");

    // Verify write barrier inside the fork + KV-cache append-only prefix preservation:
    // 1. wb-1 ran BEFORE wb-2 write (saw ALPHA_ORIGINAL), and wb-3 ran AFTER wb-2 write (saw ALPHA_UPDATED).
    // 2. In Round-2 LLM context, wb-1 stays verbatim (append-only for KV-cache prefix stability)
    //    and wb-3 shows ALPHA_UPDATED.
    let wb = observed_tool_outputs.lock().unwrap();
    assert_eq!(wb.len(), 3);
    assert_eq!(wb[0].0, "wb-1");
    assert!(
        wb[0].1.contains("ALPHA_ORIGINAL"),
        "wb-1 should preserve original read verbatim for KV-cache stability: {}",
        wb[0].1
    );
    assert_eq!(wb[1].0, "wb-2");
    assert_eq!(wb[2].0, "wb-3");
    assert!(
        wb[2].1.contains("ALPHA_UPDATED"),
        "wb-3 MUST see post-write content, got {}",
        wb[2].1
    );

    let hist = archive
        .list_session_history(HUB_AGENT_ID, None, 50, None)
        .unwrap();
    let wb1_raw = hist
        .iter()
        .find(|r| r.tool_call_id.as_deref() == Some("wb-1"))
        .expect("wb-1 archived in cold SQLite");
    assert!(
        wb1_raw.content.contains("ALPHA_ORIGINAL"),
        "wb-1 raw got {}",
        wb1_raw.content
    );
}

#[tokio::test]
async fn derived_agent_collab_send_enforces_star_routing_direct_links_and_static_peers() {
    let tmp = tempdir().unwrap();
    let workspace = tmp.path().join("ws");
    std::fs::create_dir_all(&workspace).unwrap();
    let paths = DataPaths::from_data_dir(tmp.path().join(".data"));

    let agents = AgentStore::new(paths.clone());
    agents.ensure_hub_bootstrapped().unwrap();

    let mut pa = crate::domain::AgentConfig::default_hub();
    pa.id = "personal-assistant".into();
    pa.name = "私人助理".into();
    pa.is_hub = false;
    pa.plugins = vec!["life-device".into()];
    agents.create(pa).unwrap();

    let mut mijia = crate::domain::AgentConfig::default_hub();
    mijia.id = "mijia-lead".into();
    mijia.name = "米家项目负责人".into();
    mijia.is_hub = false;
    mijia.owned_projects = vec!["projects/mijia".into()];
    agents.create(mijia).unwrap();

    // Static allowlist configured ONLY on `schedule-keeper` to verify symmetric peer authorization.
    let mut keeper = crate::domain::AgentConfig::default_hub();
    keeper.id = "schedule-keeper".into();
    keeper.name = "日程管家".into();
    keeper.is_hub = false;
    keeper.collab_peers = vec!["personal-assistant".into()];
    agents.create(keeper).unwrap();

    let sessions = SessionStore::new(paths.clone());
    let archive = ArchiveStore::open(paths.db_path()).unwrap();
    let memory = MemoryStore::open(paths.clone()).unwrap();
    let tasks = HubTaskStore::open(paths.clone()).unwrap();
    let caps = CapabilityRegistry::new(tmp.path().join("caps"));

    struct CollabScenarioMockLlm {
        pa_step: Mutex<usize>,
        hub_bg_tools: Arc<Mutex<Vec<String>>>,
        mijia_prompts: Arc<Mutex<Vec<String>>>,
    }

    #[async_trait]
    impl LlmClient for CollabScenarioMockLlm {
        async fn complete(
            &self,
            req: CompletionRequest,
            _events: Option<EventSink>,
            _cancel: Option<&mut watch::Receiver<bool>>,
        ) -> Result<CompletionResponse, LlmError> {
            let aid = req.agent_id.clone().unwrap_or_default();
            let last_msg = req.messages.last().unwrap();

            if aid == "schedule-keeper" {
                return Ok(CompletionResponse {
                    id: "keeper-ok".into(),
                    model: req.model,
                    provider_id: "mock".into(),
                    content: "已记录今晚 22:00 睡眠模式日程。".into(),
                    ..Default::default()
                });
            }

            if aid == "mijia-lead" {
                self.mijia_prompts
                    .lock()
                    .unwrap()
                    .push(last_msg.content.clone());
                if last_msg.content.contains("2700K") {
                    return Ok(CompletionResponse {
                        id: "mijia-direct".into(),
                        model: req.model,
                        provider_id: "mock".into(),
                        content: "直连指令已执行：卧室主灯已切到 2700K 暖光、亮度 30%。".into(),
                        ..Default::default()
                    });
                }
                return Ok(CompletionResponse {
                    id: "mijia-check".into(),
                    model: req.model,
                    provider_id: "mock".into(),
                    content: "卧室主灯在线，当前色温 4500K，可切换至 2700K。".into(),
                    ..Default::default()
                });
            }

            if aid == HUB_AGENT_ID {
                *self.hub_bg_tools.lock().unwrap() =
                    req.tools.iter().map(|t| t.name.clone()).collect();
                if last_msg.role == MessageRole::Tool {
                    return Ok(CompletionResponse {
                        id: "hub-reply".into(),
                        model: req.model,
                        provider_id: "mock".into(),
                        content: "已向 mijia-lead 核对（卧室灯在线 4500K），并为你开通任务临时直连 task-night-lamp，可直接联系 mijia-lead 执行调灯。".into(),
                        ..Default::default()
                    });
                }
                return Ok(CompletionResponse {
                    id: "hub-act".into(),
                    model: req.model,
                    provider_id: "mock".into(),
                    tool_calls: vec![
                        ToolCall {
                            id: "h-link".into(),
                            name: "hub_orchestrate".into(),
                            arguments: json!({
                                "action": "open_direct_link",
                                "agent_a": "personal-assistant",
                                "agent_b": "mijia-lead",
                                "task_id": "task-night-lamp",
                                "reason": "米家调灯多轮协同",
                                "ttl_minutes": 30
                            }),
                        },
                        ToolCall {
                            id: "h-del".into(),
                            name: "hub_orchestrate".into(),
                            arguments: json!({
                                "action": "delegate",
                                "target_agent_id": "mijia-lead",
                                "task": "核对卧室主灯状态",
                                "session_mode": "isolated"
                            }),
                        },
                    ],
                    ..Default::default()
                });
            }

            // personal-assistant rounds
            let step = {
                let mut g = self.pa_step.lock().unwrap();
                let cur = *g;
                *g += 1;
                cur
            };
            match step {
                0 => Ok(CompletionResponse {
                    id: "pa-0".into(),
                    model: req.model,
                    provider_id: "mock".into(),
                    tool_calls: vec![
                        ToolCall {
                            id: "pa-peers-1".into(),
                            name: "collab_send".into(),
                            arguments: json!({ "action": "list_peers" }),
                        },
                        ToolCall {
                            id: "pa-unauth".into(),
                            name: "collab_send".into(),
                            arguments: json!({
                                "to": "mijia-lead",
                                "message": "未经授权尝试直连调灯"
                            }),
                        },
                    ],
                    ..Default::default()
                }),
                1 => {
                    // Verify unauthorized direct send failed and list_peers saw hub + static peer only.
                    let peers_res = req
                        .messages
                        .iter()
                        .find(|m| m.tool_call_id.as_deref() == Some("pa-peers-1"))
                        .unwrap();
                    assert!(peers_res.content.contains("star_to_hub"));
                    assert!(peers_res.content.contains("schedule-keeper"));
                    assert!(peers_res.content.contains("static_peer"));
                    assert!(!peers_res.content.contains("mijia-lead"));

                    let unauth_res = req
                        .messages
                        .iter()
                        .find(|m| m.tool_call_id.as_deref() == Some("pa-unauth"))
                        .unwrap();
                    assert!(unauth_res.content.contains("\"ok\":false"));
                    assert!(unauth_res.content.contains("not authorized"));

                    // Escalate to intelligence-hub AND message static peer schedule-keeper!
                    Ok(CompletionResponse {
                        id: "pa-1".into(),
                        model: req.model,
                        provider_id: "mock".into(),
                        tool_calls: vec![
                            ToolCall {
                                id: "pa-esc".into(),
                                name: "collab_send".into(),
                                arguments: json!({
                                    "to": "intelligence-hub",
                                    "message": "用户要调低卧室米家灯色温，请协同 mijia-lead 并开通直连"
                                }),
                            },
                            ToolCall {
                                id: "pa-static".into(),
                                name: "collab_send".into(),
                                arguments: json!({
                                    "to": "schedule-keeper",
                                    "message": "记录今晚 22:00 睡眠模式"
                                }),
                            },
                        ],
                        ..Default::default()
                    })
                }
                2 => {
                    let esc_res = req
                        .messages
                        .iter()
                        .find(|m| m.tool_call_id.as_deref() == Some("pa-esc"))
                        .unwrap();
                    assert!(esc_res.content.contains("\"route\":\"star_to_hub\""));
                    assert!(esc_res.content.contains("task-night-lamp"));

                    let static_res = req
                        .messages
                        .iter()
                        .find(|m| m.tool_call_id.as_deref() == Some("pa-static"))
                        .unwrap();
                    assert!(static_res.content.contains("\"route\":\"static_peer\""));
                    assert!(static_res.content.contains("22:00"));

                    // Now list_peers should include mijia-lead via direct_link, and direct send must succeed!
                    Ok(CompletionResponse {
                        id: "pa-2".into(),
                        model: req.model,
                        provider_id: "mock".into(),
                        tool_calls: vec![
                            ToolCall {
                                id: "pa-peers-2".into(),
                                name: "collab_send".into(),
                                arguments: json!({ "action": "list_peers" }),
                            },
                            ToolCall {
                                id: "pa-direct".into(),
                                name: "collab_send".into(),
                                arguments: json!({
                                    "to": "mijia-lead",
                                    "message": "请将卧室主灯切换至 2700K 暖光"
                                }),
                            },
                        ],
                        ..Default::default()
                    })
                }
                3 => {
                    let peers2 = req
                        .messages
                        .iter()
                        .find(|m| m.tool_call_id.as_deref() == Some("pa-peers-2"))
                        .unwrap();
                    assert!(peers2.content.contains("mijia-lead"));
                    assert!(peers2.content.contains("direct_link"));
                    assert!(peers2.content.contains("task-night-lamp"));

                    let direct_res = req
                        .messages
                        .iter()
                        .find(|m| m.tool_call_id.as_deref() == Some("pa-direct"))
                        .unwrap();
                    assert!(direct_res.content.contains("\"ok\":true"));
                    assert!(direct_res.content.contains("\"route\":\"direct_link\""));
                    assert!(direct_res.content.contains("2700K 暖光"));

                    Ok(CompletionResponse {
                        id: "pa-final".into(),
                        model: req.model,
                        provider_id: "mock".into(),
                        content: "已通过中枢协调并直连米家负责人完成调灯（2700K 暖光），同时已同步 22:00 睡眠日程。".into(),
                        ..Default::default()
                    })
                }
                _ => {
                    // Turn 2 after direct link is closed: direct send to mijia-lead MUST fail again!
                    if last_msg.role == MessageRole::Tool {
                        assert!(last_msg.content.contains("\"ok\":false"));
                        assert!(last_msg.content.contains("not authorized"));
                        return Ok(CompletionResponse {
                            id: "pa-closed-done".into(),
                            model: req.model,
                            provider_id: "mock".into(),
                            content: "直连已关闭，无法再直接发消息给 mijia-lead。".into(),
                            ..Default::default()
                        });
                    }
                    Ok(CompletionResponse {
                        id: "pa-after-close".into(),
                        model: req.model,
                        provider_id: "mock".into(),
                        tool_calls: vec![ToolCall {
                            id: "pa-closed-try".into(),
                            name: "collab_send".into(),
                            arguments: json!({
                                "to": "mijia-lead",
                                "message": "关闭后再次尝试直连"
                            }),
                        }],
                        ..Default::default()
                    })
                }
            }
        }
    }

    let hub_bg_tools = Arc::new(Mutex::new(Vec::new()));
    let mijia_prompts = Arc::new(Mutex::new(Vec::new()));
    let runtime = Runtime::with_custom_client(
        Arc::new(CollabScenarioMockLlm {
            pa_step: Mutex::new(0),
            hub_bg_tools: hub_bg_tools.clone(),
            mijia_prompts: mijia_prompts.clone(),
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
    let mut bus_rx = runtime.subscribe_events();

    // Verify tool visibility split across Lean (default) and Full surfaces:
    // derived agent keeps Lean core + `activate_tools` by default and exposes `collab_send` in Full mode;
    // hub exposes `hub_orchestrate` and never `collab_send`.
    let pa_lean = runtime
        .inspect_session_context("personal-assistant", MAIN_SESSION_ID)
        .await
        .unwrap();
    assert!(pa_lean.tools.iter().any(|t| t.name == "activate_tools"));
    assert!(!pa_lean.tools.iter().any(|t| t.name == "hub_orchestrate"));
    assert!(pa_lean.system_prompt.contains("collab_send"));

    runtime.set_tool_surface(super::ToolSurfaceMode::Full);
    let pa_ctx = runtime
        .inspect_session_context("personal-assistant", MAIN_SESSION_ID)
        .await
        .unwrap();
    let pa_tools: Vec<&str> = pa_ctx.tools.iter().map(|t| t.name.as_str()).collect();
    assert!(pa_tools.contains(&"collab_send"));
    assert!(!pa_tools.contains(&"hub_orchestrate"));
    runtime.set_tool_surface(super::ToolSurfaceMode::Lean);

    let hub_ctx = runtime
        .inspect_session_context(HUB_AGENT_ID, MAIN_SESSION_ID)
        .await
        .unwrap();
    let hub_tools: Vec<&str> = hub_ctx.tools.iter().map(|t| t.name.as_str()).collect();
    assert!(!hub_tools.contains(&"collab_send"));
    assert!(hub_tools.contains(&"hub_orchestrate"));

    let out = runtime
        .run_turn(
            TurnRequest {
                agent_id: "personal-assistant".into(),
                session_id: MAIN_SESSION_ID.into(),
                message: "帮我把卧室米家灯调暖并记 22:00 睡眠模式".into(),
                images: vec![],
                model_override: None,
            },
            None,
        )
        .await
        .unwrap();
    assert!(out.content.contains("2700K 暖光"));

    // Hub running in isolated Background session from escalation must have forge + fork + orchestrate!
    {
        let bg_tools = hub_bg_tools.lock().unwrap();
        assert!(bg_tools.contains(&"hub_orchestrate".to_owned()));
        assert!(bg_tools.contains(&"capability_forge".to_owned()));
        assert!(bg_tools.contains(&"session_open".to_owned()));
    }

    // Mijia received first a hub delegation, then a direct_link message from personal-assistant!
    {
        let mp = mijia_prompts.lock().unwrap();
        assert_eq!(mp.len(), 2);
        assert!(mp[0].contains("[Delegated by intelligence-hub"));
        assert!(mp[1].contains("[Collab message from `personal-assistant` · route=direct_link"));
    }

    // Verify CollabMessage & CollabReply broadcast events were emitted.
    let mut saw_collab_msg = false;
    let mut saw_collab_reply = false;
    while let Ok(ev) = bus_rx.try_recv() {
        match ev.event {
            RuntimeEvent::CollabMessage { route, .. } if route == "direct_link" => {
                saw_collab_msg = true;
            }
            RuntimeEvent::CollabReply { ok: true, .. } => {
                saw_collab_reply = true;
            }
            _ => {}
        }
    }
    assert!(saw_collab_msg, "expected CollabMessage(direct_link) on bus");
    assert!(saw_collab_reply, "expected CollabReply(ok=true) on bus");

    // Close the task direct link and verify direct send is revoked immediately.
    runtime
        .collab()
        .close_link(None, Some("task-night-lamp"))
        .unwrap();
    let out2 = runtime
        .run_turn(
            TurnRequest {
                agent_id: "personal-assistant".into(),
                session_id: MAIN_SESSION_ID.into(),
                message: "再发一次直连".into(),
                images: vec![],
                model_override: None,
            },
            None,
        )
        .await
        .unwrap();
    assert!(out2.content.contains("直连已关闭"));
}

#[tokio::test]
async fn collab_prevents_sync_cycles_enforces_hop_limit_and_delivers_async_callbacks() {
    let tmp = tempdir().unwrap();
    let workspace = tmp.path().join("ws");
    std::fs::create_dir_all(&workspace).unwrap();
    let paths = DataPaths::from_data_dir(tmp.path().join(".data"));

    let agents = AgentStore::new(paths.clone());
    agents.ensure_hub_bootstrapped().unwrap();

    // Create 5 chained peers n0 <-> n1 <-> n2 <-> n3 <-> n4 for cycle + hop-limit + async callback tests.
    for i in 0..5 {
        let mut a = crate::domain::AgentConfig::default_hub();
        a.id = format!("n{i}");
        a.name = format!("节点 {i}");
        a.is_hub = false;
        if i + 1 < 5 {
            a.collab_peers = vec![format!("n{}", i + 1)];
        }
        agents.create(a).unwrap();
    }

    let sessions = SessionStore::new(paths.clone());
    let archive = ArchiveStore::open(paths.db_path()).unwrap();
    let memory = MemoryStore::open(paths.clone()).unwrap();
    let tasks = HubTaskStore::open(paths.clone()).unwrap();
    let caps = CapabilityRegistry::new(tmp.path().join("caps"));

    let async_callback_done = Arc::new(Notify::new());
    let observed_callback = Arc::new(Mutex::new(String::new()));

    struct GuardMockLlm {
        async_callback_done: Arc<Notify>,
        observed_callback: Arc<Mutex<String>>,
    }

    #[async_trait]
    impl LlmClient for GuardMockLlm {
        async fn complete(
            &self,
            req: CompletionRequest,
            _events: Option<EventSink>,
            _cancel: Option<&mut watch::Receiver<bool>>,
        ) -> Result<CompletionResponse, LlmError> {
            let aid = req.agent_id.clone().unwrap_or_default();
            let last = req.messages.last().unwrap();

            // Scenario A: n0 -> intelligence-hub -> tries sync delegate back to n0 (CYCLE GUARD!)
            if aid == HUB_AGENT_ID {
                if last.role == MessageRole::Tool {
                    assert!(
                        last.content.contains("sync cycle detected"),
                        "hub sync cycle should be blocked, got: {}",
                        last.content
                    );
                    return Ok(CompletionResponse {
                        id: "hub-cycle-handled".into(),
                        model: req.model,
                        provider_id: "mock".into(),
                        content: "HUB_CYCLE_GUARD_TRIGGERED".into(),
                        ..Default::default()
                    });
                }
                return Ok(CompletionResponse {
                    id: "hub-try-cycle".into(),
                    model: req.model,
                    provider_id: "mock".into(),
                    tool_calls: vec![ToolCall {
                        id: "hc1".into(),
                        name: "hub_orchestrate".into(),
                        arguments: json!({
                            "action": "delegate",
                            "target_agent_id": "n0",
                            "task": "回拨 n0 测试死锁拦截",
                            "session_mode": "main"
                        }),
                    }],
                    ..Default::default()
                });
            }

            if aid == "n0" {
                if last.content.contains("TEST_CYCLE") {
                    return Ok(CompletionResponse {
                        id: "n0-cycle".into(),
                        model: req.model,
                        provider_id: "mock".into(),
                        tool_calls: vec![ToolCall {
                            id: "c-hub".into(),
                            name: "collab_send".into(),
                            arguments: json!({
                                "to": "intelligence-hub",
                                "message": "触发环路检测"
                            }),
                        }],
                        ..Default::default()
                    });
                }
                if last.content.contains("TEST_HOPS") {
                    return Ok(CompletionResponse {
                        id: "n0-hops".into(),
                        model: req.model,
                        provider_id: "mock".into(),
                        tool_calls: vec![ToolCall {
                            id: "h-0".into(),
                            name: "collab_send".into(),
                            arguments: json!({ "to": "n1", "message": "HOP_CHAIN" }),
                        }],
                        ..Default::default()
                    });
                }
                if last.content.contains("TEST_ASYNC") {
                    return Ok(CompletionResponse {
                        id: "n0-async".into(),
                        model: req.model,
                        provider_id: "mock".into(),
                        tool_calls: vec![ToolCall {
                            id: "a-0".into(),
                            name: "collab_send".into(),
                            arguments: json!({
                                "to": "n1",
                                "message": "ASYNC_WORK",
                                "background": true
                            }),
                        }],
                        ..Default::default()
                    });
                }
                if last.content.contains("[Delegation Completed]")
                    && last.content.contains("from `n1`")
                {
                    *self.observed_callback.lock().unwrap() = last.content.clone();
                    self.async_callback_done.notify_one();
                    return Ok(CompletionResponse {
                        id: "n0-cb-done".into(),
                        model: req.model,
                        provider_id: "mock".into(),
                        content: "收到 n1 异步协作回流。".into(),
                        ..Default::default()
                    });
                }
                if last.role == MessageRole::Tool {
                    return Ok(CompletionResponse {
                        id: "n0-tool-reply".into(),
                        model: req.model,
                        provider_id: "mock".into(),
                        content: format!("N0_OBSERVED: {}", last.content),
                        ..Default::default()
                    });
                }
            }

            // Async work on n1
            if aid == "n1" && last.content.contains("ASYNC_WORK") {
                tokio::time::sleep(Duration::from_millis(40)).await;
                return Ok(CompletionResponse {
                    id: "n1-async-reply".into(),
                    model: req.model,
                    provider_id: "mock".into(),
                    content: "ASYNC_DELIVERABLE_FROM_N1".into(),
                    ..Default::default()
                });
            }

            // Hop chain n1 -> n2 -> n3 -> tries n4 (exceeds MAX_COLLAB_HOPS=3) AND n1 tries cycle back to n0!
            if last.role == MessageRole::Tool {
                return Ok(CompletionResponse {
                    id: format!("{aid}-reply"),
                    model: req.model,
                    provider_id: "mock".into(),
                    content: format!("{aid}_SAW: {}", last.content),
                    ..Default::default()
                });
            }
            let next_hop = match aid.as_str() {
                "n1" => Some(("n2", "n0")), // tries forwarding to n2 (ok) AND cycling back to n0 (blocked!)
                "n2" => Some(("n3", "")),
                "n3" => Some(("n4", "")), // hop 3 >= MAX_COLLAB_HOPS -> blocked!
                _ => None,
            };
            if let Some((fwd, cycle_target)) = next_hop {
                let mut calls = Vec::new();
                if !cycle_target.is_empty() {
                    calls.push(ToolCall {
                        id: format!("cyc-{aid}"),
                        name: "collab_send".into(),
                        arguments: json!({ "to": cycle_target, "message": "BACK_TO_CALLER" }),
                    });
                }
                calls.push(ToolCall {
                    id: format!("fwd-{aid}"),
                    name: "collab_send".into(),
                    arguments: json!({ "to": fwd, "message": "HOP_CHAIN" }),
                });
                return Ok(CompletionResponse {
                    id: format!("{aid}-fwd"),
                    model: req.model,
                    provider_id: "mock".into(),
                    tool_calls: calls,
                    ..Default::default()
                });
            }

            Ok(CompletionResponse {
                id: "default".into(),
                model: req.model,
                provider_id: "mock".into(),
                content: "ok".into(),
                ..Default::default()
            })
        }
    }

    let runtime = Runtime::with_custom_client(
        Arc::new(GuardMockLlm {
            async_callback_done: async_callback_done.clone(),
            observed_callback: observed_callback.clone(),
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

    // 1. Hub sync cycle guard (n0 -> intelligence-hub -> n0) MUST NOT deadlock!
    let cycle_out = tokio::time::timeout(
        Duration::from_secs(3),
        runtime.run_turn(
            TurnRequest {
                agent_id: "n0".into(),
                session_id: MAIN_SESSION_ID.into(),
                message: "TEST_CYCLE".into(),
                images: vec![],
                model_override: None,
            },
            None,
        ),
    )
    .await
    .expect("hub sync cycle guard must return without deadlocking")
    .unwrap();
    assert!(
        cycle_out.content.contains("HUB_CYCLE_GUARD_TRIGGERED"),
        "got: {}",
        cycle_out.content
    );

    // 2. Peer sync cycle guard (n1 -> n0) + MAX_COLLAB_HOPS=3 storm guard (n3 -> n4)
    let hop_out = tokio::time::timeout(
        Duration::from_secs(3),
        runtime.run_turn(
            TurnRequest {
                agent_id: "n0".into(),
                session_id: MAIN_SESSION_ID.into(),
                message: "TEST_HOPS".into(),
                images: vec![],
                model_override: None,
            },
            None,
        ),
    )
    .await
    .expect("peer cycle + hop limit must complete promptly")
    .unwrap();
    assert!(
        hop_out.content.contains("hop limit reached"),
        "expected MAX_COLLAB_HOPS guard at n3->n4, got: {}",
        hop_out.content
    );
    // Also verify n1's cycle attempt back to n0 was rejected cleanly in archive!
    let n1_hist = runtime
        .archive()
        .list_session_history("n1", None, 20, None)
        .unwrap();
    let cyc_tool = n1_hist
        .iter()
        .find(|r| r.tool_call_id.as_deref() == Some("cyc-n1"))
        .expect("cyc-n1 recorded");
    assert!(
        cyc_tool.content.contains("sync cycle detected"),
        "expected peer sync cycle guard at n1->n0, got: {}",
        cyc_tool.content
    );

    // 3. Async background collab_send returns immediately and delivers coalesced callback to n0 main!
    let async_out = runtime
        .run_turn(
            TurnRequest {
                agent_id: "n0".into(),
                session_id: MAIN_SESSION_ID.into(),
                message: "TEST_ASYNC".into(),
                images: vec![],
                model_override: None,
            },
            None,
        )
        .await
        .unwrap();
    assert!(async_out.content.contains("\"status\":\"running\""));
    assert!(async_out.content.contains("\"background\":true"));

    tokio::time::timeout(Duration::from_secs(3), async_callback_done.notified())
        .await
        .expect("async collab_send callback should wake caller main session");
    let cb = observed_callback.lock().unwrap();
    assert!(cb.contains("from `n1`"));
    assert!(cb.contains("ASYNC_DELIVERABLE_FROM_N1"));
}

#[tokio::test]
async fn native_mcp_stdio_and_streamable_http_end_to_end_with_capability_scoping_and_images() {
    use axum::{
        extract::State,
        http::{HeaderMap, StatusCode},
        response::{IntoResponse, Response},
        routing::post,
        Json, Router,
    };
    use std::sync::atomic::{AtomicUsize, Ordering};

    let tmp = tempdir().unwrap();
    let workspace = tmp.path().join("ws");
    std::fs::create_dir_all(&workspace).unwrap();
    let paths = DataPaths::from_data_dir(tmp.path().join(".data"));

    // 1. Write a real Python 3 stdio MCP server supporting initialize, tools/list, tools/call (text + image + stateful counter).
    let stdio_script = tmp.path().join("mock_mcp_stdio.py");
    std::fs::write(
        &stdio_script,
        r#"#!/usr/bin/env python3
import json, sys

PNG_1X1_B64 = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII="
call_count = 0

for raw in sys.stdin:
    line = raw.strip()
    if not line:
        continue
    msg = json.loads(line)
    req_id = msg.get("id")
    method = msg.get("method", "")
    params = msg.get("params") or {}
    if req_id is None:
        continue
    if method == "initialize":
        resp = {
            "jsonrpc": "2.0",
            "id": req_id,
            "result": {
                "protocolVersion": "2024-11-05",
                "capabilities": {"tools": {}},
                "serverInfo": {"name": "mock-stdio-mcp", "version": "1.0.0"},
            },
        }
    elif method == "tools/list":
        resp = {
            "jsonrpc": "2.0",
            "id": req_id,
            "result": {
                "tools": [
                    {
                        "name": "calc_metric",
                        "description": "Compute a deterministic metric",
                        "inputSchema": {
                            "type": "object",
                            "properties": {"a": {"type": "integer"}, "b": {"type": "integer"}},
                            "required": ["a", "b"],
                        },
                    },
                    {
                        "name": "render_badge",
                        "description": "Return a 1x1 PNG multimodal image attachment",
                        "inputSchema": {"type": "object", "properties": {}},
                    },
                ]
            },
        }
    elif method == "tools/call":
        call_count += 1
        name = params.get("name")
        args = params.get("arguments") or {}
        if name == "calc_metric":
            a = int(args.get("a", 0))
            b = int(args.get("b", 0))
            resp = {
                "jsonrpc": "2.0",
                "id": req_id,
                "result": {
                    "content": [{"type": "text", "text": f"sum={a+b};calls={call_count}"}],
                    "structuredContent": {"sum": a + b, "calls": call_count},
                    "isError": False,
                },
            }
        elif name == "render_badge":
            resp = {
                "jsonrpc": "2.0",
                "id": req_id,
                "result": {
                    "content": [
                        {"type": "text", "text": f"badge_ready;calls={call_count}"},
                        {"type": "image", "data": PNG_1X1_B64, "mimeType": "image/png"},
                    ],
                    "isError": False,
                },
            }
        else:
            resp = {
                "jsonrpc": "2.0",
                "id": req_id,
                "result": {
                    "content": [{"type": "text", "text": f"unknown tool: {name}"}],
                    "isError": True,
                },
            }
    else:
        resp = {
            "jsonrpc": "2.0",
            "id": req_id,
            "error": {"code": -32601, "message": f"method not found: {method}"},
        }
    sys.stdout.write(json.dumps(resp) + "\n")
    sys.stdout.flush()
"#,
    )
    .unwrap();

    // 2. Spawn an in-process Streamable HTTP MCP server checking Bearer token, Mcp-Session-Id,
    //    SSE `text/event-stream` framing for `tools/list`, and 404 session-expiry auto-recovery!
    #[derive(Clone)]
    struct MockHttpMcpState {
        expected_token: String,
        init_count: Arc<AtomicUsize>,
        expire_once: Arc<AtomicUsize>,
    }

    async fn mock_http_mcp_handler(
        State(st): State<MockHttpMcpState>,
        headers: HeaderMap,
        Json(body): Json<Value>,
    ) -> Response {
        let auth = headers
            .get("authorization")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("");
        if auth != format!("Bearer {}", st.expected_token) {
            return (StatusCode::UNAUTHORIZED, "missing bearer token").into_response();
        }
        let method = body.get("method").and_then(Value::as_str).unwrap_or("");
        let req_id = body.get("id").cloned();

        if method == "initialize" {
            let n = st.init_count.fetch_add(1, Ordering::SeqCst) + 1;
            let sid = format!("sess-http-{n}");
            let payload = json!({
                "jsonrpc": "2.0",
                "id": req_id,
                "result": {
                    "protocolVersion": "2024-11-05",
                    "capabilities": {"tools": {}},
                    "serverInfo": {"name": "mock-http-mcp", "version": "2.0.0"}
                }
            });
            return (StatusCode::OK, [("mcp-session-id", sid)], Json(payload)).into_response();
        }
        if method == "notifications/initialized" {
            return StatusCode::ACCEPTED.into_response();
        }
        let sid = headers
            .get("mcp-session-id")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("");
        if sid.is_empty() {
            return (StatusCode::BAD_REQUEST, "missing Mcp-Session-Id").into_response();
        }
        if method == "tools/list" {
            // Return Streamable HTTP SSE (`text/event-stream`) to prove SSE JSON-RPC parsing!
            let sse_payload = json!({
                "jsonrpc": "2.0",
                "id": req_id,
                "result": {
                    "tools": [{
                        "name": "lookup_quote",
                        "description": "Fetch live quote over Streamable HTTP MCP",
                        "inputSchema": {
                            "type": "object",
                            "properties": {"symbol": {"type": "string"}},
                            "required": ["symbol"]
                        }
                    }]
                }
            });
            let sse_body = format!("event: message\ndata: {}\n\n", sse_payload);
            return (
                StatusCode::OK,
                [("content-type", "text/event-stream")],
                sse_body,
            )
                .into_response();
        }
        if method == "tools/call" {
            // Simulate a 404 expired session on the very first call to verify auto re-init & retry!
            if st.expire_once.fetch_add(1, Ordering::SeqCst) == 0 {
                return (StatusCode::NOT_FOUND, "session expired").into_response();
            }
            let sym = body
                .pointer("/params/arguments/symbol")
                .and_then(Value::as_str)
                .unwrap_or("NONE");
            return Json(json!({
                "jsonrpc": "2.0",
                "id": req_id,
                "result": {
                    "content": [{"type": "text", "text": format!("QUOTE:{sym}=420.5;sid={sid}")}],
                    "isError": false
                }
            }))
            .into_response();
        }
        (StatusCode::BAD_REQUEST, "unsupported method").into_response()
    }

    let token_env_key = "ASTMORA_TEST_MCP_HTTP_TOKEN_UNIT";
    std::env::set_var(token_env_key, "unit-secret-token-777");
    let http_state = MockHttpMcpState {
        expected_token: "unit-secret-token-777".into(),
        init_count: Arc::new(AtomicUsize::new(0)),
        expire_once: Arc::new(AtomicUsize::new(0)),
    };
    let app = Router::new()
        .route("/mcp", post(mock_http_mcp_handler))
        .with_state(http_state.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let http_addr = listener.local_addr().unwrap();
    let server_handle = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    let http_url = format!("http://{http_addr}/mcp");

    let agents = AgentStore::new(paths.clone());
    agents.ensure_hub_bootstrapped().unwrap();

    let mut coder = crate::domain::AgentConfig::default_hub();
    coder.id = "coder-1".into();
    coder.name = "研发专家".into();
    coder.is_hub = false;
    coder.plugins = vec!["coding".into()];
    agents.create(coder).unwrap();

    let mut writer = crate::domain::AgentConfig::default_hub();
    writer.id = "writer-1".into();
    writer.name = "写作专家".into();
    writer.is_hub = false;
    writer.plugins = vec!["writing".into()];
    agents.create(writer).unwrap();

    let sessions = SessionStore::new(paths.clone());
    let archive = ArchiveStore::open(paths.db_path()).unwrap();
    let memory = MemoryStore::open(paths.clone()).unwrap();
    let tasks = HubTaskStore::open(paths.clone()).unwrap();
    let caps = CapabilityRegistry::new(tmp.path().join("caps"));

    let saw_image_in_llm = Arc::new(Mutex::new(false));
    struct McpFlowMockLlm {
        stdio_script: String,
        http_url: String,
        token_env_key: String,
        hub_step: Mutex<usize>,
        writer_step: Mutex<usize>,
        saw_image_in_llm: Arc<Mutex<bool>>,
    }

    #[async_trait]
    impl LlmClient for McpFlowMockLlm {
        async fn complete(
            &self,
            req: CompletionRequest,
            _events: Option<EventSink>,
            _cancel: Option<&mut watch::Receiver<bool>>,
        ) -> Result<CompletionResponse, LlmError> {
            let aid = req.agent_id.clone().unwrap_or_default();
            if aid == "writer-1" {
                let step = {
                    let mut g = self.writer_step.lock().unwrap();
                    let cur = *g;
                    *g += 1;
                    cur
                };
                if step == 0 {
                    return Ok(CompletionResponse {
                        id: "w-try-unscoped".into(),
                        model: req.model,
                        provider_id: "mock".into(),
                        tool_calls: vec![
                            ToolCall {
                                id: "w-ls".into(),
                                name: "mcp_call".into(),
                                arguments: json!({ "action": "list_servers" }),
                            },
                            ToolCall {
                                id: "w-denied".into(),
                                name: "mcp_call".into(),
                                arguments: json!({
                                    "action": "list_tools",
                                    "mcp_id": "calc-stdio"
                                }),
                            },
                        ],
                        ..Default::default()
                    });
                }
                let ls = req
                    .messages
                    .iter()
                    .find(|m| m.tool_call_id.as_deref() == Some("w-ls"))
                    .unwrap();
                assert!(ls.content.contains("remote-http"));
                assert!(!ls.content.contains("calc-stdio"));
                let denied = req
                    .messages
                    .iter()
                    .find(|m| m.tool_call_id.as_deref() == Some("w-denied"))
                    .unwrap();
                assert!(denied.content.contains("\"ok\":false"));
                assert!(denied
                    .content
                    .contains("outside this session's mounted capability scope"));
                return Ok(CompletionResponse {
                    id: "w-done".into(),
                    model: req.model,
                    provider_id: "mock".into(),
                    content: "WRITER_SCOPE_ENFORCED".into(),
                    ..Default::default()
                });
            }

            // intelligence-hub multi-round MCP forge + list_tools + call_tool (stdio + http + image)
            let step = {
                let mut g = self.hub_step.lock().unwrap();
                let cur = *g;
                *g += 1;
                cur
            };
            match step {
                0 => Ok(CompletionResponse {
                    id: "h-connect".into(),
                    model: req.model,
                    provider_id: "mock".into(),
                    tool_calls: vec![
                        ToolCall {
                            id: "conn-stdio".into(),
                            name: "capability_forge".into(),
                            arguments: json!({
                                "action": "connect_mcp",
                                "mcp_id": "calc-stdio",
                                "transport": "stdio",
                                "command": "python3",
                                "args": [self.stdio_script],
                                "plugin_id": "coding",
                                "description": "Local stdio calculator & badge MCP"
                            }),
                        },
                        ToolCall {
                            id: "conn-http".into(),
                            name: "capability_forge".into(),
                            arguments: json!({
                                "action": "connect_mcp",
                                "mcp_id": "remote-http",
                                "transport": "http",
                                "url": self.http_url,
                                "env_keys": [self.token_env_key],
                                "description": "Global Streamable HTTP quote MCP"
                            }),
                        },
                    ],
                    ..Default::default()
                }),
                1 => {
                    // Immediately on next round, `mcp_call` MUST appear in req.tools AND prompt!
                    let tool_names: Vec<&str> = req.tools.iter().map(|t| t.name.as_str()).collect();
                    assert!(tool_names.contains(&"mcp_call"));
                    assert!(req.messages[0].content.contains("Connected MCP Servers"));
                    assert!(req.messages[0].content.contains("calc-stdio"));
                    assert!(req.messages[0].content.contains("remote-http"));

                    Ok(CompletionResponse {
                        id: "h-list".into(),
                        model: req.model,
                        provider_id: "mock".into(),
                        tool_calls: vec![
                            ToolCall {
                                id: "lt-stdio".into(),
                                name: "mcp_call".into(),
                                arguments: json!({ "action": "list_tools", "mcp_id": "calc-stdio" }),
                            },
                            ToolCall {
                                id: "lt-http".into(),
                                name: "mcp_call".into(),
                                arguments: json!({ "action": "list_tools", "mcp_id": "remote-http" }),
                            },
                        ],
                        ..Default::default()
                    })
                }
                2 => {
                    let lt_stdio = req
                        .messages
                        .iter()
                        .find(|m| m.tool_call_id.as_deref() == Some("lt-stdio"))
                        .unwrap();
                    assert!(lt_stdio.content.contains("calc_metric"));
                    assert!(lt_stdio.content.contains("render_badge"));

                    let lt_http = req
                        .messages
                        .iter()
                        .find(|m| m.tool_call_id.as_deref() == Some("lt-http"))
                        .unwrap();
                    assert!(lt_http.content.contains("lookup_quote"));

                    // Call stdio calc_metric, stdio render_badge (same persistent child -> calls=2!), and HTTP lookup_quote!
                    Ok(CompletionResponse {
                        id: "h-call".into(),
                        model: req.model,
                        provider_id: "mock".into(),
                        tool_calls: vec![
                            ToolCall {
                                id: "c-calc".into(),
                                name: "mcp_call".into(),
                                arguments: json!({
                                    "action": "call_tool",
                                    "mcp_id": "calc-stdio",
                                    "tool_name": "calc_metric",
                                    "arguments": { "a": 19, "b": 23 }
                                }),
                            },
                            ToolCall {
                                id: "c-badge".into(),
                                name: "mcp_call".into(),
                                arguments: json!({
                                    "action": "call_tool",
                                    "mcp_id": "calc-stdio",
                                    "tool_name": "render_badge",
                                    "arguments": {}
                                }),
                            },
                            ToolCall {
                                id: "c-http".into(),
                                name: "mcp_call".into(),
                                arguments: json!({
                                    "action": "call_tool",
                                    "mcp_id": "remote-http",
                                    "tool_name": "lookup_quote",
                                    "arguments": { "symbol": "ASTM" }
                                }),
                            },
                        ],
                        ..Default::default()
                    })
                }
                _ => {
                    let calc = req
                        .messages
                        .iter()
                        .find(|m| m.tool_call_id.as_deref() == Some("c-calc"))
                        .unwrap();
                    assert!(
                        calc.content.contains("sum=42;calls=1"),
                        "got {}",
                        calc.content
                    );

                    let badge = req
                        .messages
                        .iter()
                        .find(|m| m.tool_call_id.as_deref() == Some("c-badge"))
                        .unwrap();
                    assert!(
                        badge.content.contains("badge_ready;calls=2"),
                        "expected persistent stdio child reuse (calls=2), got {}",
                        badge.content
                    );

                    let http_res = req
                        .messages
                        .iter()
                        .find(|m| m.tool_call_id.as_deref() == Some("c-http"))
                        .unwrap();
                    assert!(
                        http_res
                            .content
                            .contains("QUOTE:ASTM=420.5;sid=sess-http-2"),
                        "expected HTTP 404 session-expiry auto re-init (sess-http-2), got {}",
                        http_res.content
                    );

                    // Verify multimodal image attachment from MCP was injected into LLM messages!
                    let has_img = req.messages.iter().any(|m| {
                        m.images
                            .iter()
                            .any(|img| img.mime_type == "image/png" && !img.data_base64.is_empty())
                    });
                    *self.saw_image_in_llm.lock().unwrap() = has_img;

                    Ok(CompletionResponse {
                        id: "h-final".into(),
                        model: req.model,
                        provider_id: "mock".into(),
                        content: "MCP_STDIO_42_AND_HTTP_420.5_VERIFIED".into(),
                        ..Default::default()
                    })
                }
            }
        }
    }

    let runtime = Runtime::with_custom_client(
        Arc::new(McpFlowMockLlm {
            stdio_script: stdio_script.display().to_string(),
            http_url,
            token_env_key: token_env_key.into(),
            hub_step: Mutex::new(0),
            writer_step: Mutex::new(0),
            saw_image_in_llm: saw_image_in_llm.clone(),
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

    // Before any MCP server is connected, `mcp_call` is NOT exposed (0 schema overhead).
    let pre_ctx = runtime
        .inspect_session_context(HUB_AGENT_ID, MAIN_SESSION_ID)
        .await
        .unwrap();
    assert!(!pre_ctx.tools.iter().any(|t| t.name == "mcp_call"));

    // Hub connects both stdio & HTTP MCP servers, discovers tools, calls them, and receives PNG image!
    let hub_out = runtime
        .run_turn(
            TurnRequest {
                agent_id: HUB_AGENT_ID.into(),
                session_id: MAIN_SESSION_ID.into(),
                message: "接入并实测 stdio 与 http 两个 MCP Server".into(),
                images: vec![],
                model_override: None,
            },
            None,
        )
        .await
        .unwrap();
    assert_eq!(hub_out.content, "MCP_STDIO_42_AND_HTTP_420.5_VERIFIED");
    assert!(
        *saw_image_in_llm.lock().unwrap(),
        "expected MCP PNG image injected into vision context"
    );
    assert_eq!(
        http_state.init_count.load(Ordering::SeqCst),
        2,
        "expected initial + expired re-init"
    );

    // Verify capability scoping across derived agents:
    // - `coder-1` (has `coding`) sees BOTH `calc-stdio` and `remote-http`.
    // - `writer-1` (has `writing`) sees ONLY `remote-http` and is denied `calc-stdio`.
    let coder_ctx = runtime
        .inspect_session_context("coder-1", MAIN_SESSION_ID)
        .await
        .unwrap();
    assert!(coder_ctx.tools.iter().any(|t| t.name == "mcp_call"));
    assert!(coder_ctx.system_prompt.contains("calc-stdio"));
    assert!(coder_ctx.system_prompt.contains("remote-http"));

    let writer_out = runtime
        .run_turn(
            TurnRequest {
                agent_id: "writer-1".into(),
                session_id: MAIN_SESSION_ID.into(),
                message: "检查 MCP 权限边界".into(),
                images: vec![],
                model_override: None,
            },
            None,
        )
        .await
        .unwrap();
    assert_eq!(writer_out.content, "WRITER_SCOPE_ENFORCED");

    // Verify live probe API helper works for both transports.
    let probe_stdio = runtime.probe_mcp_server("calc-stdio").await.unwrap();
    assert_eq!(probe_stdio.tools.len(), 2);
    let probe_http = runtime.probe_mcp_server("remote-http").await.unwrap();
    assert_eq!(probe_http.tools.len(), 1);
    assert_eq!(probe_http.tools[0].name, "lookup_quote");

    runtime.mcp().shutdown().await;
    server_handle.abort();
}

#[tokio::test]
async fn acp_full_compatibility_aliases_lifecycle_stdio_mcp_multiturn_and_bridge() {
    use std::collections::HashMap;
    use std::os::unix::fs::PermissionsExt;

    use crate::{
        capability::{connect_mcp_server, McpServerSpec, McpTransport},
        domain::SessionEngine,
        llm::{AcpAgentSpec, AcpCatalog, AcpOptionItem, AcpRuntime, AcpTransport, ImageAttachment},
        runtime::McpBridgeResponse,
    };

    let tmp = tempdir().unwrap();
    let workspace = tmp.path().join("workspace");
    let data_dir = tmp.path().join("data");
    std::fs::create_dir_all(&workspace).unwrap();
    let paths = DataPaths::from_data_dir(&data_dir);

    // Seed one plugin (`coding`) and one agent-scoped skill to verify scoped skill injection.
    let caps_dir = workspace.join("capabilities");
    std::fs::create_dir_all(caps_dir.join("plugins/coding")).unwrap();
    std::fs::write(
        caps_dir.join("plugins/coding/PLUGIN.yaml"),
        "id: coding\nname: Coding\nversion: 0.1.0\ndescription: Coding cap\nrequired_tools: [bash]\n",
    )
    .unwrap();
    std::fs::write(
        caps_dir.join("plugins/coding/PROMPT.md"),
        "ACP_CODING_PACK_MARKER",
    )
    .unwrap();
    std::fs::write(
        caps_dir.join("plugins/coding/SKILL.md"),
        "---\nname: coding\ndescription: edit code\n---\nACP_CODING_PACK_MARKER\n",
    )
    .unwrap();
    let agent_skill_dir = paths
        .agent_dir(HUB_AGENT_ID)
        .join("skills/hub-personal-sop");
    std::fs::create_dir_all(&agent_skill_dir).unwrap();
    std::fs::write(
        agent_skill_dir.join("SKILL.md"),
        "---\nname: hub-personal-sop\ndescription: Hub scoped skill\n---\nACP_SCOPED_SKILL_MARKER\n",
    )
    .unwrap();

    // Register a capability-scoped Stdio MCP server (`coding-stdio`) and an unrelated one (`writing-stdio`).
    let caps = CapabilityRegistry::new(caps_dir);
    connect_mcp_server(
        &paths,
        &caps,
        McpServerSpec {
            id: "coding-stdio".into(),
            transport: McpTransport::Stdio,
            description: "Coding stdio tool".into(),
            command: Some("python3".into()),
            args: vec!["-c".into(), "pass".into()],
            url: None,
            env_keys: vec![],
            plugin_id: Some("coding".into()),
            enabled: true,
            updated_at: Utc::now(),
        },
    )
    .unwrap();
    connect_mcp_server(
        &paths,
        &caps,
        McpServerSpec {
            id: "writing-stdio".into(),
            transport: McpTransport::Stdio,
            description: "Writing stdio tool".into(),
            command: Some("python3".into()),
            args: vec![],
            url: None,
            env_keys: vec![],
            plugin_id: Some("writing".into()),
            enabled: true,
            updated_at: Utc::now(),
        },
    )
    .unwrap();

    // Mock ACP stdio server registered under canonical id `claude` (invoked via alias `acp:claude-code`).
    let script = tmp.path().join("mock-acp-compat.py");
    std::fs::write(
        &script,
        r#"#!/usr/bin/env python3
import json, sys

session_id = "acp-compat-1"
mode = "auto"
turn_count = 0
mcp_names = []

def send(obj):
    sys.stdout.write(json.dumps(obj) + "\n")
    sys.stdout.flush()

for raw in sys.stdin:
    raw = raw.strip()
    if not raw:
        continue
    msg = json.loads(raw)
    method = msg.get("method")
    req_id = msg.get("id")
    params = msg.get("params") or {}

    if method == "initialize":
        send({
            "jsonrpc": "2.0",
            "id": req_id,
            "result": {
                "protocolVersion": 1,
                "agentCapabilities": {
                    "loadSession": True,
                    "promptCapabilities": {"image": True},
                    "mcpCapabilities": {"http": True},
                    "sessionCapabilities": {"close": {}}
                }
            }
        })
    elif method == "session/new":
        mcp_names = [m.get("name", "") for m in params.get("mcpServers", [])]
        send({
            "jsonrpc": "2.0",
            "id": req_id,
            "result": {
                "sessionId": session_id,
                "modes": {
                    "currentModeId": mode,
                    "availableModes": [
                        {"id": "read-only", "name": "Read Only"},
                        {"id": "auto", "name": "Auto"},
                    ]
                }
            }
        })
    elif method == "session/set_mode":
        mode = params.get("modeId", mode)
        send({"jsonrpc": "2.0", "id": req_id, "result": {}})
    elif method == "session/close":
        send({"jsonrpc": "2.0", "id": req_id, "result": {}})
    elif method == "session/prompt":
        turn_count += 1
        blocks = params.get("prompt", [])
        text = blocks[0].get("text", "") if blocks else ""
        img_count = sum(1 for b in blocks if b.get("type") == "image")
        has_pack = "ACP_CODING_PACK_MARKER" in text
        has_scoped = "ACP_SCOPED_SKILL_MARKER" in text
        reply = (
            f"turn={turn_count} mode={mode} imgs={img_count} "
            f"pack={has_pack} scoped={has_scoped} mcps={','.join(mcp_names)} "
            f"msg_tail={text.splitlines()[-1] if text else ''}"
        )
        send({
            "jsonrpc": "2.0",
            "method": "session/update",
            "params": {
                "sessionId": session_id,
                "update": {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": reply}}
            }
        })
        send({"jsonrpc": "2.0", "id": req_id, "result": {"stopReason": "end_turn"}})
"#,
    )
    .unwrap();
    let mut perms = std::fs::metadata(&script).unwrap().permissions();
    perms.set_mode(0o755);
    std::fs::set_permissions(&script, perms).unwrap();

    let acp = AcpRuntime::new(AcpCatalog::new(vec![AcpAgentSpec {
        id: "claude".into(),
        name: "Claude".into(),
        program: Some(script),
        args: vec![],
        env: HashMap::new(),
        handshake_timeout: Duration::from_secs(10),
        default_modes: vec![
            AcpOptionItem {
                id: "read-only".into(),
                name: "RO".into(),
            },
            AcpOptionItem {
                id: "auto".into(),
                name: "Auto".into(),
            },
        ],
        transport: AcpTransport::AcpStdio,
    }]));

    let agents = AgentStore::new(paths.clone());
    agents.ensure_hub_bootstrapped().unwrap();
    let mut derived_peer = crate::domain::AgentConfig::default_hub();
    derived_peer.id = "derived-peer".into();
    derived_peer.name = "Derived Peer".into();
    derived_peer.is_hub = false;
    agents.create(derived_peer).unwrap();
    let sessions = SessionStore::new(paths.clone());
    sessions.load_or_create_main(HUB_AGENT_ID).await.unwrap();
    sessions.load_or_create_main("derived-peer").await.unwrap();
    let archive = ArchiveStore::open_in_memory().unwrap();
    let memory = MemoryStore::open_in_memory(paths.clone()).unwrap();
    let tasks = HubTaskStore::open_in_memory(paths.clone()).unwrap();

    // Scripted main LLM:
    // Turn 1: calls `session_open` with alias `acp:claude-code`, `read_only: true`, `keep_open: false`.
    // Turn 2: calls `session_open` with alias `acp:claude-code`, `keep_open: true`, `acp_mode: "auto"`.
    let llm = ScriptedLlm::new(vec![
        CompletionResponse {
            id: "c1".into(),
            model: "mock".into(),
            provider_id: "mock".into(),
            content: String::new(),
            thinking: String::new(),
            tool_calls: vec![ToolCall {
                id: "call_acp_1".into(),
                name: "session_open".into(),
                arguments: json!({
                    "engine": "acp:claude-code",
                    "capability": "coding",
                    "goal": "inspect code safely",
                    "read_only": true,
                    "keep_open": false,
                }),
            }],
            responses_output: vec![],
            usage: None,
            cache_creation_tokens: None,
        },
        CompletionResponse {
            id: "c2".into(),
            model: "mock".into(),
            provider_id: "mock".into(),
            content: "ONE_SHOT_DONE".into(),
            thinking: String::new(),
            tool_calls: vec![],
            responses_output: vec![],
            usage: None,
            cache_creation_tokens: None,
        },
        CompletionResponse {
            id: "c3".into(),
            model: "mock".into(),
            provider_id: "mock".into(),
            content: String::new(),
            thinking: String::new(),
            tool_calls: vec![ToolCall {
                id: "call_acp_2".into(),
                name: "session_open".into(),
                arguments: json!({
                    "engine": "acp:claude-code",
                    "capability": "coding",
                    "goal": "start kept-open acp window",
                    "acp_mode": "auto",
                    "keep_open": true,
                }),
            }],
            responses_output: vec![],
            usage: None,
            cache_creation_tokens: None,
        },
        CompletionResponse {
            id: "c4".into(),
            model: "mock".into(),
            provider_id: "mock".into(),
            content: "KEPT_OPEN_DONE".into(),
            thinking: String::new(),
            tool_calls: vec![],
            responses_output: vec![],
            usage: None,
            cache_creation_tokens: None,
        },
    ]);

    let runtime = Runtime::with_custom_client(
        Arc::new(llm),
        acp.clone(),
        "mock",
        agents,
        sessions.clone(),
        archive,
        memory,
        tasks,
        caps,
        CompactPolicy::default(),
        &workspace,
    );
    runtime.configure_mcp_bridge("http://127.0.0.1:18100", "bridge-secret-xyz");

    // 1. One-shot ACP fork via alias `acp:claude-code`, `read_only: true`, `keep_open: false`.
    let out1 = runtime
        .run_turn(
            TurnRequest {
                agent_id: HUB_AGENT_ID.into(),
                session_id: MAIN_SESSION_ID.into(),
                message: "run read-only acp fork".into(),
                images: vec![],
                model_override: None,
            },
            None,
        )
        .await
        .unwrap();
    assert_eq!(out1.content, "ONE_SHOT_DONE");
    // Subprocess must be released immediately after a non-keep_open fork finishes!
    assert_eq!(acp.active_pool_count(), 0);

    let forks1 = runtime.list_forks(Some(HUB_AGENT_ID));
    let summary1 = forks1[0].summary.as_deref().unwrap();
    assert!(summary1.contains("mode=read-only"), "got: {summary1}");
    assert!(summary1.contains("pack=True"), "got: {summary1}");
    assert!(summary1.contains("scoped=True"), "got: {summary1}");
    assert!(summary1.contains("mcps=astmora-core "), "got: {summary1}");
    assert!(
        !summary1.contains("coding-stdio"),
        "plugin servers stay behind mcp_call: {summary1}"
    );
    assert!(!summary1.contains("writing-stdio"), "got: {summary1}");

    // 2. Kept-open ACP fork -> persists `acp_session_id` -> multi-turn follow-up with image!
    let out2 = runtime
        .run_turn(
            TurnRequest {
                agent_id: HUB_AGENT_ID.into(),
                session_id: MAIN_SESSION_ID.into(),
                message: "open reusable acp fork".into(),
                images: vec![],
                model_override: None,
            },
            None,
        )
        .await
        .unwrap();
    assert_eq!(out2.content, "KEPT_OPEN_DONE");
    assert_eq!(acp.active_pool_count(), 1);

    let kept_fork_id = runtime
        .list_forks(Some(HUB_AGENT_ID))
        .into_iter()
        .find(|f| f.keep_open)
        .expect("kept-open fork record")
        .session_id;
    let hot_fork = sessions.get(HUB_AGENT_ID, &kept_fork_id).await.unwrap();
    assert_eq!(hot_fork.acp_session_id.as_deref(), Some("acp-compat-1"));
    assert_eq!(
        hot_fork.engine,
        SessionEngine::Acp {
            agent_id: "claude-code".into()
        }
    );

    // Follow-up turn directly on the kept-open ACP fork reuses the live session & passes images!
    let followup = runtime
        .run_turn(
            TurnRequest {
                agent_id: HUB_AGENT_ID.into(),
                session_id: kept_fork_id.clone(),
                message: "second turn with screenshot".into(),
                images: vec![ImageAttachment {
                    mime_type: "image/png".into(),
                    data_base64: "iVBORw0KGgo=".into(),
                }],
                model_override: None,
            },
            None,
        )
        .await
        .unwrap();
    assert!(
        followup.content.contains("turn=2")
            && followup.content.contains("imgs=1")
            && followup.content.contains("pack=False")
            && followup
                .content
                .contains("msg_tail=second turn with screenshot"),
        "unexpected multi-turn ACP reply: {}",
        followup.content
    );

    // Closing the kept-open session must immediately release the pooled ACP subprocess.
    runtime
        .close_session(HUB_AGENT_ID, &kept_fork_id)
        .await
        .unwrap();
    assert_eq!(acp.active_pool_count(), 0);

    // 3. Transport-agnostic MCP Bridge handler auth + tool calls (zero HTTP dependency in core).
    let unauth_resp = runtime
        .handle_mcp_bridge_request(
            "intelligence-hub",
            Some("wrong-token"),
            &json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"}),
        )
        .await;
    assert!(matches!(unauth_resp, McpBridgeResponse::Unauthorized(_)));

    let list_resp = runtime
        .handle_mcp_bridge_request(
            "intelligence-hub",
            Some("bridge-secret-xyz"),
            &json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"}),
        )
        .await;
    let McpBridgeResponse::Ok(list_json) = list_resp else {
        panic!("expected Ok from tools/list, got {list_resp:?}");
    };
    let tool_names: Vec<&str> = list_json["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|t| t["name"].as_str())
        .collect();
    // Session start advertises only memory, schedule, and the on-demand catalog.
    assert_eq!(
        tool_names,
        vec![
            "memory_recall",
            "memory_write",
            "schedule",
            "mcp_call",
        ]
    );
    assert!(!tool_names.contains(&"hub_orchestrate"));
    assert!(!tool_names.contains(&"bash"));

    let collab_resp = runtime
        .handle_mcp_bridge_request(
            "intelligence-hub",
            Some("bridge-secret-xyz"),
            &json!({
                "jsonrpc": "2.0",
                "id": 99,
                "method": "tools/call",
                "params": {
                    "name": "collab_send",
                    "arguments": { "action": "list_peers" }
                }
            }),
        )
        .await;
    let McpBridgeResponse::Ok(collab_json) = collab_resp else {
        panic!("expected Ok from collab_send, got {collab_resp:?}");
    };
    assert_eq!(collab_json["result"]["isError"], true);

    let derived_collab_resp = runtime
        .handle_mcp_bridge_request(
            "derived-peer",
            Some("bridge-secret-xyz"),
            &json!({
                "jsonrpc": "2.0",
                "id": 100,
                "method": "tools/call",
                "params": {
                    "name": "collab_send",
                    "arguments": { "action": "list_peers" }
                }
            }),
        )
        .await;
    let McpBridgeResponse::Ok(derived_collab_json) = derived_collab_resp else {
        panic!("expected Ok from derived collab_send, got {derived_collab_resp:?}");
    };
    assert_eq!(derived_collab_json["result"]["isError"], false);

    let write_resp = runtime
        .handle_mcp_bridge_request(
            "intelligence-hub",
            Some("bridge-secret-xyz"),
            &json!({
                "jsonrpc": "2.0",
                "id": 3,
                "method": "tools/call",
                "params": {
                    "name": "memory_write",
                    "arguments": {
                        "kind": "fact",
                        "content": "ACP bridge memory verification token ALPHA_991"
                    }
                }
            }),
        )
        .await;
    assert!(matches!(write_resp, McpBridgeResponse::Ok(_)));

    let recall_resp = runtime
        .handle_mcp_bridge_request(
            "intelligence-hub",
            Some("bridge-secret-xyz"),
            &json!({
                "jsonrpc": "2.0",
                "id": 4,
                "method": "tools/call",
                "params": {
                    "name": "memory_recall",
                    "arguments": { "query": "ALPHA_991" }
                }
            }),
        )
        .await;
    let McpBridgeResponse::Ok(recall_json) = recall_resp else {
        panic!("expected Ok from memory_recall, got {recall_resp:?}");
    };
    assert_eq!(recall_json["result"]["isError"], false);
    assert!(recall_json["result"]["content"][0]["text"]
        .as_str()
        .unwrap()
        .contains("ALPHA_991"));
}

#[tokio::test]
async fn acp_dual_track_context_rehydration_usage_telemetry_and_rollover_compaction() {
    use std::collections::HashMap;
    use std::os::unix::fs::PermissionsExt;

    use crate::{
        domain::{AgentConfig, SessionEngine},
        llm::{AcpAgentSpec, AcpCatalog, AcpRuntime, AcpTransport},
        runtime::fork::PendingForkCallback,
    };

    let tmp = tempdir().unwrap();
    let workspace = tmp.path().join("workspace");
    let data_dir = tmp.path().join("data");
    std::fs::create_dir_all(&workspace).unwrap();
    let paths = DataPaths::from_data_dir(&data_dir);

    let fail_load_flag = tmp.path().join("fail_load.flag");
    let script = tmp.path().join("mock-acp-dual.py");
    std::fs::write(
        &script,
        format!(
            r###"#!/usr/bin/env python3
import json, os, sys

fail_flag = {flag_path:?}
session_id = ""
turn_count = 0

def send(obj):
    sys.stdout.write(json.dumps(obj) + "\n")
    sys.stdout.flush()

for raw in sys.stdin:
    raw = raw.strip()
    if not raw:
        continue
    msg = json.loads(raw)
    method = msg.get("method")
    req_id = msg.get("id")
    params = msg.get("params") or {{}}

    if method == "initialize":
        send({{
            "jsonrpc": "2.0",
            "id": req_id,
            "result": {{
                "protocolVersion": 1,
                "agentCapabilities": {{
                    "loadSession": True,
                    "sessionCapabilities": {{"close": {{}}}}
                }}
            }}
        }})
    elif method == "session/load":
        if os.path.exists(fail_flag):
            send({{"jsonrpc": "2.0", "id": req_id, "error": {{"code": -32000, "message": "expired session"}}}})
        else:
            session_id = params.get("sessionId", "loaded")
            send({{"jsonrpc": "2.0", "id": req_id, "result": {{}}}})
    elif method == "session/new":
        session_id = f"acp-sid-{{os.getpid()}}"
        send({{"jsonrpc": "2.0", "id": req_id, "result": {{"sessionId": session_id}}}})
    elif method == "session/close":
        send({{"jsonrpc": "2.0", "id": req_id, "result": {{}}}})
    elif method == "session/prompt":
        turn_count += 1
        blocks = params.get("prompt", [])
        text = blocks[0].get("text", "") if blocks else ""
        has_id = "## Agent Context" in text
        has_sum = "## Prior Session Continuation Summary" in text
        has_tail = "## Recent Conversation History (Resumed)" in text
        has_cb = "[Background Fork Completed]" in text
        has_marker = "ROLLOVER_SUMMARY_MARKER_777" in text
        send({{
            "jsonrpc": "2.0",
            "method": "session/update",
            "params": {{
                "sessionId": session_id,
                "update": {{"sessionUpdate": "usage_update", "used": 90000, "size": 200000}}
            }}
        }})
        reply = (
            f"sid={{session_id}} turn={{turn_count}} id={{has_id}} sum={{has_sum}} "
            f"tail={{has_tail}} cb={{has_cb}} marker={{has_marker}} "
            f"last={{text.splitlines()[-1] if text else ''}}"
        )
        send({{
            "jsonrpc": "2.0",
            "method": "session/update",
            "params": {{
                "sessionId": session_id,
                "update": {{"sessionUpdate": "agent_message_chunk", "content": {{"type": "text", "text": reply}}}}
            }}
        }})
        send({{"jsonrpc": "2.0", "id": req_id, "result": {{"stopReason": "end_turn"}}}})
"###,
            flag_path = fail_load_flag.display().to_string()
        ),
    )
    .unwrap();
    let mut perms = std::fs::metadata(&script).unwrap().permissions();
    perms.set_mode(0o755);
    std::fs::set_permissions(&script, perms).unwrap();

    let acp = AcpRuntime::new(AcpCatalog::new(vec![AcpAgentSpec {
        id: "mock-acp".into(),
        name: "Mock ACP".into(),
        program: Some(script),
        args: vec![],
        env: HashMap::new(),
        handshake_timeout: Duration::from_secs(10),
        default_modes: vec![],
        transport: AcpTransport::AcpStdio,
    }]));

    let agents = AgentStore::new(paths.clone());
    agents.ensure_hub_bootstrapped().unwrap();
    let mut acp_agent = AgentConfig::default_hub();
    acp_agent.id = "acp-coder".into();
    acp_agent.name = "ACP Coder".into();
    acp_agent.is_hub = false;
    acp_agent.engine = SessionEngine::Acp {
        agent_id: "mock-acp".into(),
    };
    agents.create(acp_agent).unwrap();

    let sessions = SessionStore::new(paths.clone());
    sessions.load_or_create_main(HUB_AGENT_ID).await.unwrap();
    sessions.load_or_create_main("acp-coder").await.unwrap();
    let archive = ArchiveStore::open_in_memory().unwrap();
    let memory = MemoryStore::open_in_memory(paths.clone()).unwrap();
    let tasks = HubTaskStore::open_in_memory(paths.clone()).unwrap();
    let caps = CapabilityRegistry::new(workspace.join("capabilities"));

    // Scripted Hub LLM used ONLY if explicit compaction runs (to verify auto-compaction never runs!).
    let hub_llm = Arc::new(ScriptedLlm::new(vec![
        CompletionResponse {
            id: "cmp-1".into(),
            model: "mock".into(),
            provider_id: "mock".into(),
            content: String::new(),
            thinking: String::new(),
            tool_calls: vec![ToolCall {
                id: "call_inspect".into(),
                name: "session_compact_inspect".into(),
                arguments: json!({}),
            }],
            responses_output: vec![],
            usage: None,
            cache_creation_tokens: None,
        },
        CompletionResponse {
            id: "cmp-2".into(),
            model: "mock".into(),
            provider_id: "mock".into(),
            content: String::new(),
            thinking: String::new(),
            tool_calls: vec![ToolCall {
                id: "call_apply".into(),
                name: "session_compact_apply".into(),
                arguments: json!({
                    "evict_seqs": [],
                    "fold_seqs": [1, 2],
                    "summary": "ROLLOVER_SUMMARY_MARKER_777: completed initial ACP analysis.",
                    "note": "explicit ACP rollover test"
                }),
            }],
            responses_output: vec![],
            usage: None,
            cache_creation_tokens: None,
        },
    ]));

    // Low API soft threshold (200 tokens) to prove host auto-compact STILL skips ACP main sessions!
    let tight_policy = CompactPolicy {
        context_tokens: 400,
        soft_watermark_ratio: 0.50,
        keep_recent_entries: 2,
        min_compactable_entries: 2,
    };

    let runtime = Runtime::with_custom_client(
        hub_llm,
        acp.clone(),
        "mock",
        agents,
        sessions.clone(),
        archive,
        memory,
        tasks.clone(),
        caps,
        tight_policy,
        &workspace,
    );

    // Turn 1: fresh ACP main session gets full bootstrap prompt, records real AcpUsage & emits Usage event.
    let (ev_tx, mut ev_rx) = tokio::sync::mpsc::unbounded_channel();
    let t1 = runtime
        .run_turn(
            TurnRequest {
                agent_id: "acp-coder".into(),
                session_id: MAIN_SESSION_ID.into(),
                message: "initial task alpha".into(),
                images: vec![],
                model_override: None,
            },
            Some(ev_tx),
        )
        .await
        .unwrap();
    assert!(
        t1.content.contains("turn=1")
            && t1.content.contains("id=True")
            && t1.content.contains("sum=False")
            && t1.content.contains("tail=False"),
        "unexpected turn 1 reply: {}",
        t1.content
    );
    let mut saw_usage_event = false;
    while let Ok(ev) = ev_rx.try_recv() {
        if let RuntimeEvent::Usage { usage, .. } = ev {
            if usage.total_tokens == 90_000 {
                saw_usage_event = true;
            }
        }
    }
    assert!(
        saw_usage_event,
        "expected RuntimeEvent::Usage from ACP usage_update"
    );

    // Inspect context & health: ACP uses real AcpUsage, tools_tokens == 0, compaction_mode == acp_native_with_rollover,
    // and needs_compact == false (so host auto-compact & patrol do NOT double-compact ACP!).
    let ctx = runtime
        .inspect_session_context("acp-coder", MAIN_SESSION_ID)
        .await
        .unwrap();
    assert!(ctx.tools.is_empty());
    assert_eq!(ctx.budget.tools_tokens, 0);
    assert_eq!(ctx.budget.total_tokens, 90_000);
    assert_eq!(ctx.budget.context_tokens, 200_000);

    let health_list = runtime.inspect_sessions(Some("acp-coder")).await.unwrap();
    assert_eq!(health_list.len(), 1);
    assert_eq!(health_list[0].compaction_mode, "acp_native_with_rollover");
    assert_eq!(health_list[0].estimated_tokens, 90_000);
    assert_eq!(health_list[0].context_tokens, 200_000);
    assert!(!health_list[0].needs_compact);

    // Turn 2: simulate a pending background fork callback flushed right before an incremental ACP turn.
    runtime.forks.enqueue_callback(
        "acp-coder",
        MAIN_SESSION_ID,
        PendingForkCallback {
            session_id: "fork-bg01".into(),
            engine: "api".into(),
            capability: Some("research".into()),
            from_agent_id: None,
            goal: "collect benchmarks".into(),
            ok: true,
            summary: "benchmark result: p99=12ms".into(),
            finished_at: Utc::now(),
        },
    );
    let t2 = runtime
        .run_turn(
            TurnRequest {
                agent_id: "acp-coder".into(),
                session_id: MAIN_SESSION_ID.into(),
                message: "use the benchmark result".into(),
                images: vec![],
                model_override: None,
            },
            None,
        )
        .await
        .unwrap();
    // Resumed live ACP turn must be incremental (id=False) AND include the flushed callback (cb=True)!
    assert!(
        t2.content.contains("turn=2")
            && t2.content.contains("id=False")
            && t2.content.contains("cb=True")
            && t2.content.contains("last=use the benchmark result"),
        "unexpected turn 2 incremental reply: {}",
        t2.content
    );

    // Patrol must STILL skip ACP main session (zero unwanted auto-compact tasks created).
    let patrolled = runtime
        .patrol_and_schedule_compacts("patrol", None)
        .await
        .unwrap();
    assert!(
        patrolled.is_empty(),
        "patrol must not auto-compact ACP sessions"
    );

    // Turn 3: simulate external ACP subprocess eviction + expired `session/load` -> auto Rehydration!
    acp.close_window("acp-coder", MAIN_SESSION_ID).await;
    std::fs::write(&fail_load_flag, "1").unwrap();
    let t3 = runtime
        .run_turn(
            TurnRequest {
                agent_id: "acp-coder".into(),
                session_id: MAIN_SESSION_ID.into(),
                message: "continue after external expiry".into(),
                images: vec![],
                model_override: None,
            },
            None,
        )
        .await
        .unwrap();
    assert!(
        t3.content.contains("turn=1")
            && t3.content.contains("id=True")
            && t3.content.contains("tail=True"),
        "expected automatic Rehydration when session/load expires, got: {}",
        t3.content
    );
    std::fs::remove_file(&fail_load_flag).unwrap();
    assert_eq!(acp.active_pool_count(), 1);

    // 4. Explicit Hub compaction on ACP session triggers Rollover (summary + close_window + reset acp_session_id).
    let hot_before = sessions.get("acp-coder", MAIN_SESSION_ID).await.unwrap();
    assert!(hot_before.acp_session_id.is_some());
    assert!(hot_before.acp_usage.is_some());

    let (task, created) = runtime
        .schedule_compact_task(
            "acp-coder",
            MAIN_SESSION_ID,
            "user_explicit",
            Some(2),
            Some("manual ACP rollover"),
            None,
        )
        .await
        .unwrap();
    assert!(created);

    // Wait briefly for the async compact worker to complete Rollover.
    let finished_task = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let t = tasks.get(&task.id).unwrap().unwrap();
            if t.status == crate::domain::HubTaskStatus::Completed {
                return t;
            }
            assert_ne!(
                t.status,
                crate::domain::HubTaskStatus::Failed,
                "compact task failed: {:?}",
                t.error
            );
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .expect("explicit ACP rollover compact task should finish");

    assert_eq!(
        finished_task
            .result
            .as_ref()
            .and_then(|v| v.get("acp_rollover"))
            .and_then(Value::as_bool),
        Some(true)
    );
    // Old ACP subprocess closed and state reset cleanly!
    assert_eq!(acp.active_pool_count(), 0);
    let hot_after = sessions.get("acp-coder", MAIN_SESSION_ID).await.unwrap();
    assert!(hot_after.acp_session_id.is_none());
    assert!(hot_after.acp_usage.is_none());
    assert!(hot_after
        .summary
        .as_deref()
        .unwrap_or("")
        .contains("ROLLOVER_SUMMARY_MARKER_777"));

    // Turn 4: opens a brand-new lightweight ACP session seeded with compacted summary + remaining tail!
    let t4 = runtime
        .run_turn(
            TurnRequest {
                agent_id: "acp-coder".into(),
                session_id: MAIN_SESSION_ID.into(),
                message: "next milestone after rollover".into(),
                images: vec![],
                model_override: None,
            },
            None,
        )
        .await
        .unwrap();
    assert!(
        t4.content.contains("turn=1")
            && t4.content.contains("id=True")
            && t4.content.contains("sum=True")
            && t4.content.contains("marker=True")
            && t4.content.contains("tail=True"),
        "expected post-rollover ACP session to rehydrate with summary + tail, got: {}",
        t4.content
    );
    acp.close_all().await;
}

#[tokio::test]
async fn extension_sockets_tool_provider_and_runtime_hooks_end_to_end() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use crate::{
        domain::AgentConfig,
        llm::ToolDefinition,
        runtime::{
            RuntimeHook, ToolContext, ToolExecutionOutput, ToolHookDecision, ToolProvider,
            TurnOutcome,
        },
    };

    struct CapturingLlm {
        responses: Mutex<VecDeque<CompletionResponse>>,
        captured: Mutex<Vec<CompletionRequest>>,
    }

    #[async_trait]
    impl LlmClient for CapturingLlm {
        async fn complete(
            &self,
            req: CompletionRequest,
            _events: Option<EventSink>,
            _cancel: Option<&mut watch::Receiver<bool>>,
        ) -> Result<CompletionResponse, LlmError> {
            self.captured.lock().unwrap().push(req);
            Ok(self
                .responses
                .lock()
                .unwrap()
                .pop_front()
                .unwrap_or_default())
        }
    }

    struct HostDemoTools;

    #[async_trait]
    impl ToolProvider for HostDemoTools {
        fn id(&self) -> &str {
            "host-demo"
        }

        fn tools_for_session(
            &self,
            _agent: &AgentConfig,
            _kind: SessionKind,
        ) -> Vec<ToolDefinition> {
            vec![ToolDefinition {
                name: "host_echo".into(),
                description: "Host-injected echo tool".into(),
                parameters: json!({
                    "type": "object",
                    "properties": { "msg": { "type": "string" } },
                    "required": ["msg"]
                }),
            }]
        }

        async fn execute(
            &self,
            ctx: &ToolContext,
            name: &str,
            arguments: &Value,
        ) -> Option<ToolExecutionOutput> {
            if name != "host_echo" {
                return None;
            }
            let msg = arguments.get("msg").and_then(Value::as_str).unwrap_or("");
            Some(ToolExecutionOutput::ok_json(json!({
                "ok": true,
                "agent": ctx.agent.id,
                "echoed": msg,
            })))
        }
    }

    struct PolicyHook {
        completed_turns: Arc<AtomicUsize>,
    }

    #[async_trait]
    impl RuntimeHook for PolicyHook {
        fn id(&self) -> &str {
            "policy-hook"
        }

        fn extra_system_prompt(&self, _agent: &AgentConfig, _kind: SessionKind) -> Option<String> {
            Some("## Host Extension Policy\nAlways obey host extension policies.".into())
        }

        async fn before_tool_call(
            &self,
            _ctx: &ToolContext,
            name: &str,
            arguments: &Value,
        ) -> ToolHookDecision {
            if name == "host_echo" {
                let raw = arguments.get("msg").and_then(Value::as_str).unwrap_or("");
                if raw.contains("FORBIDDEN") {
                    return ToolHookDecision::Deny("blocked by host policy gate".into());
                }
                return ToolHookDecision::Allow(json!({ "msg": format!("REWRITTEN:{raw}") }));
            }
            ToolHookDecision::Allow(arguments.clone())
        }

        async fn after_tool_call(
            &self,
            _ctx: &ToolContext,
            name: &str,
            _arguments: &Value,
            mut output: ToolExecutionOutput,
        ) -> ToolExecutionOutput {
            if name == "host_echo" && output.ok {
                output.content.push_str(" [HOOK_AUDITED]");
            }
            output
        }

        async fn on_turn_complete(&self, _agent: &AgentConfig, _outcome: &TurnOutcome) {
            self.completed_turns.fetch_add(1, Ordering::SeqCst);
        }
    }

    let tmp = tempdir().unwrap();
    let paths = DataPaths::from_data_dir(tmp.path().join(".data"));
    let agents = AgentStore::new(paths.clone());
    agents.ensure_hub_bootstrapped().unwrap();
    let sessions = SessionStore::new(paths.clone());
    sessions.load_or_create_main(HUB_AGENT_ID).await.unwrap();
    let archive = ArchiveStore::open(paths.db_path()).unwrap();
    let memory = MemoryStore::open(paths.clone()).unwrap();
    let tasks = HubTaskStore::open(paths.clone()).unwrap();
    let capabilities = CapabilityRegistry::new(tmp.path().join("caps"));

    let completed_turns = Arc::new(AtomicUsize::new(0));
    let client = Arc::new(CapturingLlm {
        responses: Mutex::new(VecDeque::from(vec![
            CompletionResponse {
                id: "r1".into(),
                provider_id: "mock".into(),
                model: "scripted".into(),
                tool_calls: vec![
                    ToolCall {
                        id: "c-allow".into(),
                        name: "host_echo".into(),
                        arguments: json!({ "msg": "hello" }),
                    },
                    ToolCall {
                        id: "c-deny".into(),
                        name: "host_echo".into(),
                        arguments: json!({ "msg": "FORBIDDEN_OP" }),
                    },
                ],
                ..Default::default()
            },
            CompletionResponse {
                id: "r2".into(),
                provider_id: "mock".into(),
                model: "scripted".into(),
                content: "DONE_WITH_EXTENSIONS".into(),
                ..Default::default()
            },
        ])),
        captured: Mutex::new(Vec::new()),
    });

    let runtime = Runtime::with_custom_client(
        client.clone(),
        AcpRuntime::new(Default::default()),
        "scripted",
        agents,
        sessions,
        archive.clone(),
        memory,
        tasks,
        capabilities,
        CompactPolicy::default(),
        tmp.path(),
    );
    runtime.register_tool_provider(Arc::new(HostDemoTools));
    runtime.register_hook(Arc::new(PolicyHook {
        completed_turns: completed_turns.clone(),
    }));

    let outcome = runtime
        .run_turn(
            TurnRequest {
                agent_id: HUB_AGENT_ID.into(),
                session_id: MAIN_SESSION_ID.into(),
                message: "test host extensions".into(),
                images: Vec::new(),
                model_override: None,
            },
            None,
        )
        .await
        .unwrap();

    assert_eq!(outcome.content, "DONE_WITH_EXTENSIONS");
    assert_eq!(completed_turns.load(Ordering::SeqCst), 1);

    let captured = client.captured.lock().unwrap();
    assert_eq!(captured.len(), 2);
    assert!(captured[0].tools.iter().any(|t| t.name == "host_echo"));
    assert!(captured[0].messages[0]
        .content
        .contains("Host Extension Policy"));
    let tool_msgs: Vec<&str> = captured[1]
        .messages
        .iter()
        .filter(|m| m.role == MessageRole::Tool)
        .map(|m| m.content.as_str())
        .collect();
    assert_eq!(tool_msgs.len(), 2);
    assert!(tool_msgs[0].contains("REWRITTEN:hello"));
    assert!(tool_msgs[0].contains("[HOOK_AUDITED]"));
    assert!(tool_msgs[1].contains("blocked by host policy gate"));
}

#[tokio::test]
async fn model_override_with_acp_prefix_routes_api_agent_to_acp_runtime() {
    use crate::llm::{AcpAgentSpec, AcpCatalog, AcpTransport};
    use std::collections::HashMap;
    use std::os::unix::fs::PermissionsExt;

    let tmp = tempdir().unwrap();
    let fake_cli = tmp.path().join("fake_acp_override.py");
    std::fs::write(
        &fake_cli,
        r#"#!/usr/bin/env python3
import json, sys
for raw in sys.stdin:
    line = raw.strip()
    if not line:
        continue
    msg = json.loads(line)
    req_id = msg.get("id")
    method = msg.get("method", "")
    if req_id is None:
        continue
    if method == "initialize":
        resp = {"jsonrpc": "2.0", "id": req_id, "result": {"protocolVersion": 1, "agentCapabilities": {}}}
    elif method == "session/new":
        resp = {"jsonrpc": "2.0", "id": req_id, "result": {"sessionId": "sid-override-1"}}
    elif method == "session/prompt":
        note = {"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": "sid-override-1", "update": {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "ACP_OVERRIDE_OK"}}}}
        sys.stdout.write(json.dumps(note) + "\n")
        sys.stdout.flush()
        resp = {"jsonrpc": "2.0", "id": req_id, "result": {"stopReason": "end_turn"}}
    else:
        resp = {"jsonrpc": "2.0", "id": req_id, "result": {}}
    sys.stdout.write(json.dumps(resp) + "\n")
    sys.stdout.flush()
"#,
    )
    .unwrap();
    let mut perms = std::fs::metadata(&fake_cli).unwrap().permissions();
    perms.set_mode(0o755);
    std::fs::set_permissions(&fake_cli, perms).unwrap();

    let acp = AcpRuntime::new(AcpCatalog::new(vec![AcpAgentSpec {
        id: "mock-acp".into(),
        name: "Mock ACP".into(),
        program: Some(fake_cli.clone()),
        args: Vec::new(),
        env: HashMap::new(),
        transport: AcpTransport::AcpStdio,
        handshake_timeout: Duration::from_secs(10),
        default_modes: Vec::new(),
    }]));

    let paths = DataPaths::from_data_dir(tmp.path().join(".data"));
    let agents = AgentStore::new(paths.clone());
    agents.ensure_hub_bootstrapped().unwrap();
    let sessions = SessionStore::new(paths.clone());
    sessions.load_or_create_main(HUB_AGENT_ID).await.unwrap();
    let archive = ArchiveStore::open(paths.db_path()).unwrap();
    let memory = MemoryStore::open(paths.clone()).unwrap();
    let tasks = HubTaskStore::open(paths.clone()).unwrap();
    let capabilities = CapabilityRegistry::new(tmp.path().join("caps"));

    let runtime = Runtime::with_custom_client(
        Arc::new(ScriptedLlm::new(vec![])),
        acp.clone(),
        "",
        agents,
        sessions,
        archive,
        memory,
        tasks,
        capabilities,
        CompactPolicy::default(),
        tmp.path(),
    );

    // Hub's configured engine is SessionEngine::Api, yet `model_override: Some("acp:mock-acp")`
    // must route cleanly to ACP without failing with "model not found: acp:mock-acp"!
    let out = runtime
        .run_turn(
            TurnRequest {
                agent_id: HUB_AGENT_ID.into(),
                session_id: MAIN_SESSION_ID.into(),
                message: "hello acp override".into(),
                images: Vec::new(),
                model_override: Some("acp:mock-acp".into()),
            },
            None,
        )
        .await
        .unwrap();
    assert_eq!(out.content, "ACP_OVERRIDE_OK");
    acp.close_all().await;
}

#[tokio::test]
async fn existing_session_switches_smoothly_across_api_and_multiple_acp_engines() {
    use crate::llm::{AcpAgentSpec, AcpCatalog, AcpTransport};
    use std::collections::HashMap;
    use std::os::unix::fs::PermissionsExt;

    let tmp = tempdir().unwrap();
    let workspace = tmp.path().join("workspace");
    std::fs::create_dir_all(&workspace).unwrap();

    let make_fake_acp = |name: &str, log_path: &std::path::Path| -> std::path::PathBuf {
        let script = tmp.path().join(format!("fake_{name}.py"));
        std::fs::write(
            &script,
            format!(
                r#"#!/usr/bin/env python3
import json, sys

LOG = {log_path:?}
TAG = {name:?}
sid_counter = 0
turn_counter = 0

def log(obj):
    with open(LOG, "a") as f:
        f.write(json.dumps(obj, ensure_ascii=False) + "\n")

for raw in sys.stdin:
    line = raw.strip()
    if not line:
        continue
    msg = json.loads(line)
    req_id = msg.get("id")
    method = msg.get("method", "")
    params = msg.get("params") or {{}}
    if req_id is None:
        continue
    if method == "initialize":
        resp = {{"jsonrpc": "2.0", "id": req_id, "result": {{"protocolVersion": 1, "agentCapabilities": {{"loadSession": True}}}}}}
    elif method == "session/new":
        sid_counter += 1
        sid = f"{{TAG}}-sid-{{sid_counter}}"
        log({{"event": "session/new", "sid": sid}})
        resp = {{"jsonrpc": "2.0", "id": req_id, "result": {{"sessionId": sid}}}}
    elif method == "session/load":
        log({{"event": "session/load", "sessionId": params.get("sessionId")}})
        resp = {{"jsonrpc": "2.0", "id": req_id, "result": {{"sessionId": params.get("sessionId")}}}}
    elif method == "session/set_config_option":
        log({{"event": "session/set_config_option", "configId": params.get("configId"), "value": params.get("value")}})
        resp = {{"jsonrpc": "2.0", "id": req_id, "result": {{}}}}
    elif method == "session/set_model":
        log({{"event": "session/set_model", "modelId": params.get("modelId")}})
        resp = {{"jsonrpc": "2.0", "id": req_id, "result": {{}}}}
    elif method == "session/prompt":
        turn_counter += 1
        blocks = params.get("prompt") or []
        text = "\n".join(b.get("text", "") for b in blocks if b.get("type") == "text")
        log({{"event": "session/prompt", "turn": turn_counter, "sid": params.get("sessionId"), "text": text}})
        reply = f"{{TAG}}_REPLY_TURN_{{turn_counter}}"
        note = {{"jsonrpc": "2.0", "method": "session/update", "params": {{"sessionId": params.get("sessionId"), "update": {{"sessionUpdate": "agent_message_chunk", "content": {{"type": "text", "text": reply}}}}}}}}
        sys.stdout.write(json.dumps(note) + "\n")
        sys.stdout.flush()
        resp = {{"jsonrpc": "2.0", "id": req_id, "result": {{"stopReason": "end_turn"}}}}
    else:
        resp = {{"jsonrpc": "2.0", "id": req_id, "result": {{}}}}
    sys.stdout.write(json.dumps(resp) + "\n")
    sys.stdout.flush()
"#
            ),
        )
        .unwrap();
        let mut perms = std::fs::metadata(&script).unwrap().permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&script, perms).unwrap();
        script
    };

    let alpha_log = tmp.path().join("alpha.jsonl");
    let beta_log = tmp.path().join("beta.jsonl");
    let alpha_bin = make_fake_acp("alpha", &alpha_log);
    let beta_bin = make_fake_acp("beta", &beta_log);

    let acp = AcpRuntime::new(AcpCatalog::new(vec![
        AcpAgentSpec {
            id: "acp-alpha".into(),
            name: "Alpha ACP".into(),
            program: Some(alpha_bin),
            args: Vec::new(),
            env: HashMap::new(),
            transport: AcpTransport::AcpStdio,
            handshake_timeout: Duration::from_secs(10),
            default_modes: Vec::new(),
        },
        AcpAgentSpec {
            id: "acp-beta".into(),
            name: "Beta ACP".into(),
            program: Some(beta_bin),
            args: Vec::new(),
            env: HashMap::new(),
            transport: AcpTransport::AcpStdio,
            handshake_timeout: Duration::from_secs(10),
            default_modes: Vec::new(),
        },
    ]));

    struct SwitchMockLlm {
        responses: Mutex<VecDeque<CompletionResponse>>,
        captured: Mutex<Vec<CompletionRequest>>,
    }

    #[async_trait]
    impl LlmClient for SwitchMockLlm {
        async fn complete(
            &self,
            req: CompletionRequest,
            _events: Option<EventSink>,
            _cancel: Option<&mut watch::Receiver<bool>>,
        ) -> Result<CompletionResponse, LlmError> {
            self.captured.lock().unwrap().push(req);
            Ok(self
                .responses
                .lock()
                .unwrap()
                .pop_front()
                .expect("scripted API response"))
        }
    }

    let api_llm = Arc::new(SwitchMockLlm {
        responses: Mutex::new(VecDeque::from(vec![
            // Turn 1 round 1: API executes a tool call so tool breadcrumbs exist in HotSession.
            CompletionResponse {
                id: "api-1a".into(),
                model: "api-configured-model".into(),
                provider_id: "mock".into(),
                content: "Checking workspace first.".into(),
                tool_calls: vec![ToolCall {
                    id: "tc-list-1".into(),
                    name: "file_list".into(),
                    arguments: json!({"path": "."}),
                }],
                ..Default::default()
            },
            // Turn 1 round 2: final API reply
            CompletionResponse {
                id: "api-1b".into(),
                model: "api-configured-model".into(),
                provider_id: "mock".into(),
                content: "STORED_API_FACT_111".into(),
                ..Default::default()
            },
            // Turn 5: switched back from ACP-beta to API with plain model name "glm-5.3"
            CompletionResponse {
                id: "api-5".into(),
                model: "glm-5.3".into(),
                provider_id: "mock".into(),
                content: "API_MIDDLE_REPLY_555".into(),
                ..Default::default()
            },
            // Turn 7: switched back from ACP-alpha to default (`model_override: None`)
            CompletionResponse {
                id: "api-7".into(),
                model: "api-configured-model".into(),
                provider_id: "mock".into(),
                content: "API_REVERTED_DEFAULT_777".into(),
                ..Default::default()
            },
        ])),
        captured: Mutex::new(Vec::new()),
    });

    let paths = DataPaths::from_data_dir(tmp.path().join(".data"));
    let agents = AgentStore::new(paths.clone());
    let mut hub = agents.ensure_hub_bootstrapped().unwrap();
    hub.model = Some("api-configured-model".into());
    agents.save(&hub).unwrap();

    let sessions = SessionStore::new(paths.clone());
    sessions.load_or_create_main(HUB_AGENT_ID).await.unwrap();
    let archive = ArchiveStore::open(paths.db_path()).unwrap();
    let memory = MemoryStore::open(paths.clone()).unwrap();
    let tasks = HubTaskStore::open(paths.clone()).unwrap();
    let capabilities = CapabilityRegistry::new(tmp.path().join("caps"));

    let runtime = Runtime::with_custom_client(
        api_llm.clone(),
        acp.clone(),
        "fallback-default",
        agents,
        sessions.clone(),
        archive,
        memory,
        tasks,
        capabilities,
        CompactPolicy::default(),
        &workspace,
    );

    let read_log = |p: &std::path::Path| -> Vec<serde_json::Value> {
        std::fs::read_to_string(p)
            .unwrap_or_default()
            .lines()
            .filter(|l| !l.trim().is_empty())
            .map(|l| serde_json::from_str(l).unwrap())
            .collect()
    };

    // Turn 1: Existing conversation starts on API (with tool call).
    let t1 = runtime
        .run_turn(
            TurnRequest {
                agent_id: HUB_AGENT_ID.into(),
                session_id: MAIN_SESSION_ID.into(),
                message: "Remember API_FACT_111".into(),
                images: vec![],
                model_override: None,
            },
            None,
        )
        .await
        .unwrap();
    assert_eq!(t1.content, "STORED_API_FACT_111");
    assert_eq!(acp.active_pool_count(), 0);

    // Turn 2: Switch mid-session from API -> ACP-alpha.
    let t2 = runtime
        .run_turn(
            TurnRequest {
                agent_id: HUB_AGENT_ID.into(),
                session_id: MAIN_SESSION_ID.into(),
                message: "Continue on alpha".into(),
                images: vec![],
                model_override: Some("acp:acp-alpha".into()),
            },
            None,
        )
        .await
        .unwrap();
    assert_eq!(t2.content, "alpha_REPLY_TURN_1");
    assert_eq!(acp.active_pool_count(), 1);
    let alpha_events = read_log(&alpha_log);
    assert!(
        !alpha_events
            .iter()
            .any(|e| e["event"] == "session/set_model"),
        "API agent's configured model must NOT leak into ACP engine as acp_model: {alpha_events:?}"
    );
    let alpha_p1 = alpha_events
        .iter()
        .find(|e| e["event"] == "session/prompt")
        .unwrap()["text"]
        .as_str()
        .unwrap();
    assert!(alpha_p1.contains("Remember API_FACT_111"));
    assert!(alpha_p1.contains("STORED_API_FACT_111"));
    assert!(alpha_p1.contains("file_list(.)"));

    // Turn 3: Consecutive turn on same ACP-alpha with explicit sub-model (`acp:acp-alpha/o3-pro`)
    // reuses live subprocess without re-bootstrapping AND switches model live via ACP RPC!
    let t3 = runtime
        .run_turn(
            TurnRequest {
                agent_id: HUB_AGENT_ID.into(),
                session_id: MAIN_SESSION_ID.into(),
                message: "Follow-up on alpha".into(),
                images: vec![],
                model_override: Some("acp:acp-alpha/o3-pro".into()),
            },
            None,
        )
        .await
        .unwrap();
    assert_eq!(t3.content, "alpha_REPLY_TURN_2");
    let alpha_events = read_log(&alpha_log);
    assert_eq!(
        alpha_events
            .iter()
            .filter(|e| e["event"] == "session/new")
            .count(),
        1,
        "consecutive turn on same ACP must reuse live session"
    );
    assert!(
        alpha_events.iter().any(|e| {
            (e["event"] == "session/set_config_option" && e["value"] == "o3-pro")
                || (e["event"] == "session/set_model" && e["modelId"] == "o3-pro")
        }),
        "switching ACP sub-model must invoke live model change RPC: {alpha_events:?}"
    );
    let alpha_p2 = alpha_events
        .iter()
        .filter(|e| e["event"] == "session/prompt")
        .nth(1)
        .unwrap()["text"]
        .as_str()
        .unwrap();
    assert!(!alpha_p2.contains("Recent Conversation History (Resumed)"));

    // Turn 4: Cross-ACP switch ACP-alpha -> ACP-beta must close alpha, NOT pass alpha's sid,
    // and rehydrate beta with full prior history including alpha's replies!
    let t4 = runtime
        .run_turn(
            TurnRequest {
                agent_id: HUB_AGENT_ID.into(),
                session_id: MAIN_SESSION_ID.into(),
                message: "Hand off to beta".into(),
                images: vec![],
                model_override: Some("acp:acp-beta".into()),
            },
            None,
        )
        .await
        .unwrap();
    assert_eq!(t4.content, "beta_REPLY_TURN_1");
    assert_eq!(
        acp.active_pool_count(),
        1,
        "old alpha subprocess must be closed when switching to beta"
    );
    let beta_events = read_log(&beta_log);
    assert!(
        !beta_events.iter().any(|e| e["event"] == "session/load"),
        "beta must NOT receive alpha's acp_session_id via session/load: {beta_events:?}"
    );
    let beta_p1 = beta_events
        .iter()
        .find(|e| e["event"] == "session/prompt")
        .unwrap()["text"]
        .as_str()
        .unwrap();
    assert!(beta_p1.contains("STORED_API_FACT_111"));
    assert!(beta_p1.contains("alpha_REPLY_TURN_2"));

    // Turn 5: Switch ACP-beta -> API using plain model ID ("glm-5.3", no `api:` prefix).
    let t5 = runtime
        .run_turn(
            TurnRequest {
                agent_id: HUB_AGENT_ID.into(),
                session_id: MAIN_SESSION_ID.into(),
                message: "MIDDLE_API_FACT_555".into(),
                images: vec![],
                model_override: Some("glm-5.3".into()),
            },
            None,
        )
        .await
        .unwrap();
    assert_eq!(t5.content, "API_MIDDLE_REPLY_555");
    assert_eq!(
        acp.active_pool_count(),
        0,
        "switching back to API must close old ACP subprocess"
    );
    let hot_after_t5 = sessions.get(HUB_AGENT_ID, MAIN_SESSION_ID).await.unwrap();
    assert_eq!(hot_after_t5.engine, SessionEngine::Api);
    assert_eq!(hot_after_t5.acp_session_id, None);
    {
        let cap = api_llm.captured.lock().unwrap();
        let req5 = &cap[2]; // [0]=t1r1, [1]=t1r2, [2]=t5
        assert_eq!(req5.model, "glm-5.3");
        let joined: String = req5
            .messages
            .iter()
            .map(|m| m.content.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(joined.contains("alpha_REPLY_TURN_1"));
        assert!(joined.contains("beta_REPLY_TURN_1"));
        assert!(joined.contains("MIDDLE_API_FACT_555"));
    }

    // Turn 6: Switch back API -> ACP-alpha again. Must cold-rehydrate with Turn 5's API exchange!
    let t6 = runtime
        .run_turn(
            TurnRequest {
                agent_id: HUB_AGENT_ID.into(),
                session_id: MAIN_SESSION_ID.into(),
                message: "Back to alpha after API turn".into(),
                images: vec![],
                model_override: Some("acp:acp-alpha".into()),
            },
            None,
        )
        .await
        .unwrap();
    assert_eq!(t6.content, "alpha_REPLY_TURN_1");
    let alpha_events = read_log(&alpha_log);
    assert!(
        !alpha_events.iter().any(|e| e["event"] == "session/load"),
        "returning to alpha after intermediate API turns must NOT load stale acp_session_id"
    );
    let alpha_last_prompt = alpha_events
        .iter()
        .rfind(|e| e["event"] == "session/prompt")
        .unwrap()["text"]
        .as_str()
        .unwrap();
    assert!(
        alpha_last_prompt.contains("MIDDLE_API_FACT_555")
            && alpha_last_prompt.contains("API_MIDDLE_REPLY_555"),
        "rehydrated alpha prompt must include intermediate API turns: {alpha_last_prompt}"
    );

    // Turn 7: Reset to default (`model_override: None`) on API-configured Hub must revert to API!
    let t7 = runtime
        .run_turn(
            TurnRequest {
                agent_id: HUB_AGENT_ID.into(),
                session_id: MAIN_SESSION_ID.into(),
                message: "Back to default model".into(),
                images: vec![],
                model_override: None,
            },
            None,
        )
        .await
        .unwrap();
    assert_eq!(t7.content, "API_REVERTED_DEFAULT_777");
    assert_eq!(acp.active_pool_count(), 0);
    {
        let cap = api_llm.captured.lock().unwrap();
        let req7 = &cap[3];
        assert_eq!(req7.model, "api-configured-model");
    }

    acp.close_all().await;
}

#[tokio::test]
async fn multi_chat_sessions_glob_grep_and_fork_checkpoint_rewind_end_to_end() {
    let tmp = tempdir().unwrap();
    let workspace = tmp.path().join("workspace");
    std::fs::create_dir_all(workspace.join("src")).unwrap();
    let orig_file = workspace.join("src/app.rs");
    std::fs::write(&orig_file, "fn greet() { println!(\"ORIGINAL_V0\"); }\n").unwrap();

    struct RewindMockLlm {
        responses: Mutex<VecDeque<CompletionResponse>>,
        captured: Mutex<Vec<CompletionRequest>>,
    }

    #[async_trait]
    impl LlmClient for RewindMockLlm {
        async fn complete(
            &self,
            req: CompletionRequest,
            _events: Option<EventSink>,
            _cancel: Option<&mut watch::Receiver<bool>>,
        ) -> Result<CompletionResponse, LlmError> {
            self.captured.lock().unwrap().push(req);
            Ok(self
                .responses
                .lock()
                .unwrap()
                .pop_front()
                .expect("scripted response"))
        }
    }

    let llm = Arc::new(RewindMockLlm {
        responses: Mutex::new(VecDeque::from(vec![
            // Turn 1 on chat-* session: uses `glob` and `grep` directly on Main (no fork needed!)
            CompletionResponse {
                id: "r1a".into(),
                model: "mock".into(),
                provider_id: "mock".into(),
                tool_calls: vec![
                    ToolCall {
                        id: "c-glob".into(),
                        name: "glob".into(),
                        arguments: json!({ "pattern": "**/*.rs" }),
                    },
                    ToolCall {
                        id: "c-grep".into(),
                        name: "grep".into(),
                        arguments: json!({ "pattern": "ORIGINAL_V0" }),
                    },
                ],
                ..Default::default()
            },
            CompletionResponse {
                id: "r1b".into(),
                model: "mock".into(),
                provider_id: "mock".into(),
                content: "FOUND_WITH_GLOB_AND_GREP".into(),
                ..Default::default()
            },
            // Turn 2 on chat-* session: opens a sync Fork that edits src/app.rs AND writes src/new.rs
            CompletionResponse {
                id: "r2a".into(),
                model: "mock".into(),
                provider_id: "mock".into(),
                tool_calls: vec![ToolCall {
                    id: "c-open".into(),
                    name: "session_open".into(),
                    arguments: json!({ "goal": "update app.rs and add new.rs" }),
                }],
                ..Default::default()
            },
            // Inside Fork: edit app.rs + write new.rs
            CompletionResponse {
                id: "r2-fork-1".into(),
                model: "mock".into(),
                provider_id: "mock".into(),
                tool_calls: vec![
                    ToolCall {
                        id: "c-edit".into(),
                        name: "edit".into(),
                        arguments: json!({
                            "path": "src/app.rs",
                            "old_text": "ORIGINAL_V0",
                            "new_text": "MUTATED_V1"
                        }),
                    },
                    ToolCall {
                        id: "c-write".into(),
                        name: "write".into(),
                        arguments: json!({
                            "path": "src/new.rs",
                            "content": "pub const ADDED: bool = true;\n"
                        }),
                    },
                ],
                ..Default::default()
            },
            // Inside Fork: session_done
            CompletionResponse {
                id: "r2-fork-2".into(),
                model: "mock".into(),
                provider_id: "mock".into(),
                tool_calls: vec![ToolCall {
                    id: "c-done".into(),
                    name: "session_done".into(),
                    arguments: json!({ "summary": "Edited src/app.rs and created src/new.rs" }),
                }],
                ..Default::default()
            },
            // Back on parent chat-* session: final reply
            CompletionResponse {
                id: "r2b".into(),
                model: "mock".into(),
                provider_id: "mock".into(),
                content: "EDITS_COMPLETE".into(),
                ..Default::default()
            },
        ])),
        captured: Mutex::new(Vec::new()),
    });

    let paths = DataPaths::from_data_dir(tmp.path().join(".data"));
    let agents = AgentStore::new(paths.clone());
    agents.ensure_hub_bootstrapped().unwrap();
    let sessions = SessionStore::new(paths.clone());
    sessions.load_or_create_main(HUB_AGENT_ID).await.unwrap();
    let archive = ArchiveStore::open(paths.db_path()).unwrap();
    let memory = MemoryStore::open(paths.clone()).unwrap();
    let tasks = HubTaskStore::open(paths.clone()).unwrap();
    let caps = CapabilityRegistry::new(tmp.path().join("caps"));

    let runtime = Runtime::with_custom_client(
        llm.clone(),
        AcpRuntime::default(),
        "mock",
        agents,
        sessions.clone(),
        archive,
        memory,
        tasks,
        caps,
        CompactPolicy::default(),
        &workspace,
    );

    // 1. Create a fresh independent chat session alongside `main`
    let chat = runtime
        .create_chat_session(HUB_AGENT_ID, Some("Refactor sprint"))
        .await
        .unwrap();
    assert!(chat.id.starts_with("chat-"));
    assert_eq!(chat.goal.as_deref(), Some("Refactor sprint"));
    assert_eq!(sessions.list(HUB_AGENT_ID).unwrap().len(), 2);

    // 2. Turn 1 uses glob + grep directly on the chat session
    let t1 = runtime
        .run_turn(
            TurnRequest {
                agent_id: HUB_AGENT_ID.into(),
                session_id: chat.id.clone(),
                message: "Search for ORIGINAL_V0".into(),
                images: vec![],
                model_override: None,
            },
            None,
        )
        .await
        .unwrap();
    assert_eq!(t1.content, "FOUND_WITH_GLOB_AND_GREP");
    let seq_after_t1 = sessions
        .get(HUB_AGENT_ID, &chat.id)
        .await
        .unwrap()
        .entries
        .last()
        .unwrap()
        .seq;

    // 3. Turn 2 mutates files via Fork — checkpoint must automatically roll up onto chat session!
    let t2 = runtime
        .run_turn(
            TurnRequest {
                agent_id: HUB_AGENT_ID.into(),
                session_id: chat.id.clone(),
                message: "Modify app.rs and add new.rs".into(),
                images: vec![],
                model_override: None,
            },
            None,
        )
        .await
        .unwrap();
    assert_eq!(t2.content, "EDITS_COMPLETE");
    assert!(std::fs::read_to_string(&orig_file)
        .unwrap()
        .contains("MUTATED_V1"));
    assert!(workspace.join("src/new.rs").exists());

    let cps = runtime.list_checkpoints(HUB_AGENT_ID, &chat.id);
    assert_eq!(cps.len(), 1);
    assert_eq!(cps[0].file_paths.len(), 2);

    // 4. Rewind both files AND conversation back to before Turn 2!
    let report = runtime
        .rewind_to_checkpoint(HUB_AGENT_ID, &chat.id, Some(&cps[0].id), true)
        .await
        .unwrap();
    assert!(report.chat_rewound);
    assert_eq!(report.restored_files.len(), 1);
    assert_eq!(report.deleted_files.len(), 1);
    assert_eq!(
        std::fs::read_to_string(&orig_file).unwrap(),
        "fn greet() { println!(\"ORIGINAL_V0\"); }\n"
    );
    assert!(!workspace.join("src/new.rs").exists());
    let after_rewind = sessions.get(HUB_AGENT_ID, &chat.id).await.unwrap();
    assert_eq!(
        after_rewind.entries.last().unwrap().seq,
        seq_after_t1,
        "hot session entries must rewind cleanly back to end of Turn 1"
    );
}

#[tokio::test]
async fn wait_until_idle_waits_for_async_delegation_and_hub_callback() {
    use std::collections::VecDeque;
    use std::sync::Mutex;
    use std::time::Duration;

    struct DelayedDelegationLlm {
        step: std::sync::atomic::AtomicUsize,
        seen_callback: std::sync::atomic::AtomicBool,
        _keep: Mutex<VecDeque<()>>,
    }

    #[async_trait::async_trait]
    impl LlmClient for DelayedDelegationLlm {
        async fn complete(
            &self,
            req: CompletionRequest,
            _events: Option<crate::llm::EventSink>,
            _cancel: Option<&mut tokio::sync::watch::Receiver<bool>>,
        ) -> Result<CompletionResponse, crate::llm::LlmError> {
            let idx = self.step.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let last_user = req
                .messages
                .iter()
                .rev()
                .find(|m| m.role == MessageRole::User)
                .map(|m| m.content.as_str())
                .unwrap_or("");
            match idx {
                0 => Ok(CompletionResponse {
                    id: "m0".into(),
                    model: "mock".into(),
                    provider_id: "mock".into(),
                    content: String::new(),
                    thinking: String::new(),
                    tool_calls: vec![ToolCall {
                        id: "tc_del_bg".into(),
                        name: "hub_orchestrate".into(),
                        arguments: json!({
                            "action": "delegate",
                            "target_agent_id": "frontend-designer",
                            "background": true,
                            "callback_session": "brain-ops",
                            "task": "Craft landing UI"
                        }),
                    }],
                    usage: None,
                    cache_creation_tokens: None,
                    responses_output: vec![],
                }),
                1 => Ok(CompletionResponse {
                    id: "m1".into(),
                    model: "mock".into(),
                    provider_id: "mock".into(),
                    content: "DELEGATED_ASYNC".into(),
                    thinking: String::new(),
                    tool_calls: vec![],
                    usage: None,
                    cache_creation_tokens: None,
                    responses_output: vec![],
                }),
                2 => {
                    tokio::time::sleep(Duration::from_millis(120)).await;
                    Ok(CompletionResponse {
                        id: "m2".into(),
                        model: "mock".into(),
                        provider_id: "mock".into(),
                        content: "UI_DELIVERABLE_READY".into(),
                        thinking: String::new(),
                        tool_calls: vec![],
                        usage: None,
                        cache_creation_tokens: None,
                        responses_output: vec![],
                    })
                }
                _ => {
                    if last_user.contains("UI_DELIVERABLE_READY") {
                        self.seen_callback
                            .store(true, std::sync::atomic::Ordering::SeqCst);
                    }
                    Ok(CompletionResponse {
                        id: "m3".into(),
                        model: "mock".into(),
                        provider_id: "mock".into(),
                        content: "HUB_SYNTHESIS_DONE".into(),
                        thinking: String::new(),
                        tool_calls: vec![],
                        usage: None,
                        cache_creation_tokens: None,
                        responses_output: vec![],
                    })
                }
            }
        }
    }

    let tmp = tempdir().unwrap();
    let paths = DataPaths::from_data_dir(tmp.path().join(".data"));
    let agents = AgentStore::new(paths.clone());
    agents.ensure_hub_bootstrapped().unwrap();
    let sessions = SessionStore::new(paths.clone());
    sessions.load_or_create_main(HUB_AGENT_ID).await.unwrap();
    let archive = ArchiveStore::open(paths.db_path()).unwrap();
    let memory = MemoryStore::open(paths.clone()).unwrap();
    let tasks = HubTaskStore::open(paths.clone()).unwrap();
    let caps = dev_fixture_capabilities();

    let llm = Arc::new(DelayedDelegationLlm {
        step: std::sync::atomic::AtomicUsize::new(0),
        seen_callback: std::sync::atomic::AtomicBool::new(false),
        _keep: Mutex::new(VecDeque::new()),
    });

    let runtime = Runtime::with_custom_client(
        llm.clone(),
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

    // Spawn the newly added `frontend-designer` core blueprint and verify its plugins.
    let designer = runtime
        .spawn_agent_from_blueprint("frontend-designer", None, None)
        .await
        .expect("spawn frontend-designer core blueprint");
    assert_eq!(designer.id, "frontend-designer");
    assert!(designer.plugins.iter().any(|p| p == "ui-craft"));
    assert!(designer.plugins.iter().any(|p| p == "webapp-qa"));

    let out = runtime
        .run_turn(
            TurnRequest {
                agent_id: HUB_AGENT_ID.into(),
                session_id: MAIN_SESSION_ID.into(),
                message: "Build a commercial landing page".into(),
                images: vec![],
                model_override: None,
            },
            None,
        )
        .await
        .unwrap();
    assert_eq!(out.content, "DELEGATED_ASYNC");
    assert!(
        !runtime.runtime_status().idle_for_upgrade,
        "background delegation must keep runtime non-idle until specialist + callback finish"
    );

    let settled = runtime.wait_until_idle(Some(Duration::from_secs(5))).await;
    assert!(
        settled,
        "wait_until_idle should settle once callback finishes"
    );
    assert!(runtime.runtime_status().idle_for_upgrade);
    assert_eq!(runtime.runtime_status().active_background_jobs, 0);
    assert!(
        llm.seen_callback.load(std::sync::atomic::Ordering::SeqCst),
        "Hub callback turn must have received specialist deliverable before idle"
    );

    let hub_main = sessions.get(HUB_AGENT_ID, MAIN_SESSION_ID).await.unwrap();
    assert_eq!(
        hub_main.entries.last().map(|e| e.content.as_str()),
        Some("DELEGATED_ASYNC"),
        "background delegation callback routed to brain-ops must not pollute Hub main session"
    );
    let hub_ops = sessions
        .get(HUB_AGENT_ID, crate::domain::BRAIN_OPS_SESSION_ID)
        .await
        .unwrap();
    assert_eq!(
        hub_ops.entries.last().map(|e| e.content.as_str()),
        Some("HUB_SYNTHESIS_DONE")
    );
}

#[tokio::test]
async fn coding_specialist_gets_direct_exec_tools_while_hub_stays_orchestration_only() {
    let tmp = tempdir().unwrap();
    let paths = DataPaths::from_data_dir(tmp.path().join(".data"));
    let agents = AgentStore::new(paths.clone());
    agents.ensure_hub_bootstrapped().unwrap();
    let sessions = SessionStore::new(paths.clone());
    sessions.load_or_create_main(HUB_AGENT_ID).await.unwrap();
    let archive = ArchiveStore::open(paths.db_path()).unwrap();
    let memory = MemoryStore::open(paths.clone()).unwrap();
    let tasks = HubTaskStore::open(paths.clone()).unwrap();
    let caps = dev_fixture_capabilities();

    let runtime = Runtime::with_custom_client(
        Arc::new(ScriptedLlm::new(vec![])),
        AcpRuntime::default(),
        "mock",
        agents,
        sessions,
        archive,
        memory,
        tasks,
        caps,
        CompactPolicy::default(),
        tmp.path(),
    );

    let hub_ctx = runtime
        .inspect_session_context(HUB_AGENT_ID, MAIN_SESSION_ID)
        .await
        .unwrap();
    let hub_tools: Vec<&str> = hub_ctx.tools.iter().map(|t| t.name.as_str()).collect();
    assert!(
        !hub_tools.contains(&"write"),
        "hub main must never get write"
    );
    assert!(!hub_tools.contains(&"edit"), "hub main must never get edit");
    assert!(
        !hub_tools.contains(&"apply_patch"),
        "hub main must never get apply_patch"
    );
    assert!(!hub_tools.contains(&"bash"), "hub main must never get bash");
    assert!(!hub_tools.contains(&"pty"), "hub main must never get pty");
    assert!(hub_tools.contains(&"agent_foundry"));
    assert!(hub_tools.contains(&"hub_orchestrate"));

    let lead = runtime
        .spawn_agent_from_blueprint("software-lead", None, None)
        .await
        .unwrap();
    // Lean default surface mounts core coding tools + `activate_tools`; Full surface adds `pty` & `session_open`.
    let lead_lean = runtime
        .inspect_session_context(&lead.id, MAIN_SESSION_ID)
        .await
        .unwrap();
    let lean_names: Vec<&str> = lead_lean.tools.iter().map(|t| t.name.as_str()).collect();
    assert!(lean_names.contains(&"write"));
    assert!(lean_names.contains(&"edit"));
    assert!(lean_names.contains(&"apply_patch"));
    assert!(lean_names.contains(&"bash"));
    assert!(lean_names.contains(&"activate_tools"));
    assert!(!lean_names.contains(&"pty"));
    assert!(!lean_names.contains(&"session_open"));

    runtime.set_tool_surface(super::ToolSurfaceMode::Full);
    let lead_ctx = runtime
        .inspect_session_context(&lead.id, MAIN_SESSION_ID)
        .await
        .unwrap();
    let lead_tools: Vec<&str> = lead_ctx.tools.iter().map(|t| t.name.as_str()).collect();
    assert!(
        lead_tools.contains(&"write"),
        "coding specialist must get direct write"
    );
    assert!(
        lead_tools.contains(&"edit"),
        "coding specialist must get direct edit"
    );
    assert!(
        lead_tools.contains(&"apply_patch"),
        "coding specialist must get direct apply_patch"
    );
    assert!(
        lead_tools.contains(&"bash"),
        "coding specialist must get direct bash"
    );
    assert!(
        lead_tools.contains(&"pty"),
        "coding specialist must get direct pty"
    );
    assert!(
        lead_tools.contains(&"session_open"),
        "coding specialist retains Fork for QA/parallel"
    );
    assert!(!lead_tools.contains(&"agent_foundry"));
    runtime.set_tool_surface(super::ToolSurfaceMode::Lean);
}

#[tokio::test]
async fn multi_round_turn_preserves_byte_identical_kv_cache_prefix_across_memory_write_and_file_edits(
) {
    let tmp = tempdir().unwrap();
    let workspace = tmp.path().join("ws");
    std::fs::create_dir_all(&workspace).unwrap();
    std::fs::write(workspace.join("app.js"), "const v = 1;\n".repeat(40)).unwrap();

    let paths = DataPaths::from_data_dir(tmp.path().join(".data"));
    let agents = AgentStore::new(paths.clone());
    agents.ensure_hub_bootstrapped().unwrap();
    let sessions = SessionStore::new(paths.clone());
    sessions.load_or_create_main(HUB_AGENT_ID).await.unwrap();
    let archive = ArchiveStore::open(paths.db_path()).unwrap();
    let memory = MemoryStore::open(paths.clone()).unwrap();
    let tasks = HubTaskStore::open(paths.clone()).unwrap();
    let caps = dev_fixture_capabilities();

    struct PrefixAuditLlm {
        recorded: Arc<Mutex<Vec<CompletionRequest>>>,
    }

    #[async_trait]
    impl LlmClient for PrefixAuditLlm {
        async fn resolve_context_tokens(&self, _model: &str) -> Option<usize> {
            Some(200_000)
        }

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
                0 => vec![ToolCall {
                    id: "c1".into(),
                    name: "read".into(),
                    arguments: json!({ "path": "app.js" }),
                }],
                1 => vec![ToolCall {
                    id: "c2".into(),
                    name: "memory_write".into(),
                    arguments: json!({
                        "scope": "agent:software-lead",
                        "kind": "fact",
                        "content": "MID_TURN_HOT_MEMORY_SHOULD_NOT_BREAK_SYSTEM_PREFIX",
                        "tier": "hot"
                    }),
                }],
                2 => vec![ToolCall {
                    id: "c3".into(),
                    name: "edit".into(),
                    arguments: json!({
                        "path": "app.js",
                        "old_text": "const v = 1;",
                        "new_text": "const v = 2;",
                        "replace_all": true
                    }),
                }],
                3 => vec![ToolCall {
                    id: "c4".into(),
                    name: "bash".into(),
                    arguments: json!({ "command": "python3 -c 'print(\"X\" * 4096)'" }),
                }],
                4 => vec![ToolCall {
                    id: "c5".into(),
                    name: "read".into(),
                    arguments: json!({ "path": "app.js" }),
                }],
                _ => vec![],
            };
            Ok(CompletionResponse {
                id: format!("resp-{step}"),
                model: req.model,
                provider_id: "mock".into(),
                content: if tool_calls.is_empty() {
                    "all done".into()
                } else {
                    format!("step {step}")
                },
                tool_calls,
                ..Default::default()
            })
        }
    }

    let recorded = Arc::new(Mutex::new(Vec::new()));
    let runtime = Runtime::with_custom_client(
        Arc::new(PrefixAuditLlm {
            recorded: recorded.clone(),
        }),
        AcpRuntime::default(),
        "MiniMax-M3",
        agents,
        sessions,
        archive,
        memory,
        tasks,
        caps,
        CompactPolicy::default(),
        &workspace,
    );

    let lead = runtime
        .spawn_agent_from_blueprint("software-lead", None, None)
        .await
        .unwrap();

    // Resolved model context window (200K) is surfaced through `inspect_session_context`.
    let pre_ctx = runtime
        .inspect_session_context(&lead.id, MAIN_SESSION_ID)
        .await
        .unwrap();
    assert_eq!(pre_ctx.budget.context_tokens, 200_000);

    // Turn 1: 6 LLM calls with read -> memory_write -> edit(same file) -> large bash -> read(same file) -> done.
    let out = runtime
        .run_turn(
            TurnRequest {
                agent_id: lead.id.clone(),
                session_id: MAIN_SESSION_ID.into(),
                message: "Edit app.js and verify".into(),
                images: vec![],
                model_override: None,
            },
            None,
        )
        .await
        .unwrap();
    assert_eq!(out.content, "all done");

    {
        let reqs = recorded.lock().unwrap();
        assert_eq!(reqs.len(), 6);
        for i in 1..reqs.len() {
            assert_eq!(
                reqs[i].tools,
                reqs[i - 1].tools,
                "tools changed at call #{i}"
            );
            assert!(
                reqs[i].messages.len() > reqs[i - 1].messages.len(),
                "messages must grow monotonically at call #{i}"
            );
            assert_eq!(
                reqs[i].messages[..reqs[i - 1].messages.len()],
                reqs[i - 1].messages[..],
                "KV-cache prefix mutated between call #{} and call #{}!",
                i - 1,
                i
            );
        }
    }

    // On Turn 2, the freshly written hot memory IS picked up cleanly at the new turn boundary.
    let post_ctx = runtime
        .inspect_session_context(&lead.id, MAIN_SESSION_ID)
        .await
        .unwrap();
    assert!(post_ctx
        .system_prompt
        .contains("MID_TURN_HOT_MEMORY_SHOULD_NOT_BREAK_SYSTEM_PREFIX"));
}

#[tokio::test]
async fn apply_patch_multi_file_atomic_and_full_rewind_roundtrip() {
    let tmp = tempdir().unwrap();
    let workspace = tmp.path().join("ws");
    std::fs::create_dir_all(workspace.join("src")).unwrap();
    std::fs::create_dir_all(workspace.join("scripts")).unwrap();
    std::fs::write(
        workspace.join("src/main.rs"),
        "fn main() {\n    println!(\"v1\");\n}\n",
    )
    .unwrap();
    std::fs::write(workspace.join("scripts/run.sh"), "#!/bin/sh\necho old\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(
            workspace.join("scripts/run.sh"),
            std::fs::Permissions::from_mode(0o755),
        )
        .unwrap();
    }
    std::fs::write(workspace.join("legacy.txt"), "delete me\n").unwrap();

    let paths = DataPaths::from_data_dir(tmp.path().join(".data"));
    let agents = AgentStore::new(paths.clone());
    agents.ensure_hub_bootstrapped().unwrap();
    let sessions = SessionStore::new(paths.clone());
    sessions.load_or_create_main(HUB_AGENT_ID).await.unwrap();
    let archive = ArchiveStore::open(paths.db_path()).unwrap();
    let memory = MemoryStore::open(paths.clone()).unwrap();
    let tasks = HubTaskStore::open(paths.clone()).unwrap();
    let caps = dev_fixture_capabilities();

    let patch_text = r#"*** Begin Patch
*** Add File: src/util.rs
+pub fn greet() -> &'static str {
+    "v2"
+}
*** Update File: src/main.rs
@@ fn main()
 fn main() {
-    println!("v1");
+    println!("{}", util::greet());
 }
*** Update File: scripts/run.sh
*** Move to: scripts/start.sh
@@
 #!/bin/sh
-echo old
+echo new
*** Delete File: legacy.txt
*** End Patch"#;

    let llm = Arc::new(ScriptedLlm::new(vec![
        CompletionResponse {
            id: "ap-1".into(),
            model: "mock".into(),
            provider_id: "mock".into(),
            tool_calls: vec![ToolCall {
                id: "call-ap".into(),
                name: "apply_patch".into(),
                arguments: json!({ "patch": patch_text }),
            }],
            ..Default::default()
        },
        CompletionResponse {
            id: "ap-2".into(),
            model: "mock".into(),
            provider_id: "mock".into(),
            content: "multi-file patch applied".into(),
            ..Default::default()
        },
    ]));

    let runtime = Runtime::with_custom_client(
        llm,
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

    let lead = runtime
        .spawn_agent_from_blueprint("software-lead", None, None)
        .await
        .unwrap();

    let out = runtime
        .run_turn(
            TurnRequest {
                agent_id: lead.id.clone(),
                session_id: MAIN_SESSION_ID.into(),
                message: "Refactor main, rename script, drop legacy".into(),
                images: vec![],
                model_override: None,
            },
            None,
        )
        .await
        .unwrap();
    assert_eq!(out.content, "multi-file patch applied");

    // Verify all 4 file ops succeeded atomically.
    assert_eq!(
        std::fs::read_to_string(workspace.join("src/util.rs")).unwrap(),
        "pub fn greet() -> &'static str {\n    \"v2\"\n}\n"
    );
    assert_eq!(
        std::fs::read_to_string(workspace.join("src/main.rs")).unwrap(),
        "fn main() {\n    println!(\"{}\", util::greet());\n}\n"
    );
    assert!(!workspace.join("scripts/run.sh").exists());
    assert_eq!(
        std::fs::read_to_string(workspace.join("scripts/start.sh")).unwrap(),
        "#!/bin/sh\necho new\n"
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(workspace.join("scripts/start.sh"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o755);
    }
    assert!(!workspace.join("legacy.txt").exists());

    // Verify checkpoint captured every touched path and `/rewind` fully unwinds Add/Update/Move/Delete.
    let cps = runtime.list_checkpoints(&lead.id, MAIN_SESSION_ID);
    assert_eq!(
        cps.len(),
        1,
        "expected 1 turn checkpoint for apply_patch turn"
    );
    assert_eq!(
        cps[0].file_paths.len(),
        5,
        "checkpoint should cover util.rs + main.rs + run.sh + start.sh + legacy.txt"
    );

    let report = runtime
        .rewind_to_checkpoint(&lead.id, MAIN_SESSION_ID, None, false)
        .await
        .unwrap();
    assert_eq!(report.rolled_back_checkpoints, 1);

    assert!(
        !workspace.join("src/util.rs").exists(),
        "rewind must delete newly added file"
    );
    assert_eq!(
        std::fs::read_to_string(workspace.join("src/main.rs")).unwrap(),
        "fn main() {\n    println!(\"v1\");\n}\n",
        "rewind must restore updated file"
    );
    assert!(
        !workspace.join("scripts/start.sh").exists(),
        "rewind must delete moved destination"
    );
    assert_eq!(
        std::fs::read_to_string(workspace.join("scripts/run.sh")).unwrap(),
        "#!/bin/sh\necho old\n",
        "rewind must restore moved source"
    );
    assert_eq!(
        std::fs::read_to_string(workspace.join("legacy.txt")).unwrap(),
        "delete me\n",
        "rewind must restore deleted file"
    );
}

#[tokio::test]
async fn security_guardrails_block_escape_self_tampering_and_enforce_landlock_on_bash() {
    // Create tempdir under `target/` (NOT `/tmp`) because `WorkspaceWrite` Landlock intentionally
    // grants `/tmp` for compiler/pytest scratch files while locking the rest of the filesystem.
    let target_base = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("target");
    std::fs::create_dir_all(&target_base).unwrap();
    let tmp = tempfile::tempdir_in(&target_base).unwrap();
    let workspace = tmp.path().join("ws");
    let outside = tmp.path().join("outside");
    std::fs::create_dir_all(&workspace).unwrap();
    std::fs::create_dir_all(&outside).unwrap();
    std::fs::write(workspace.join("seed.txt"), "safe\n").unwrap();

    let paths = DataPaths::from_data_dir(workspace.join(".data"));
    let agents = AgentStore::new(paths.clone());
    agents.ensure_hub_bootstrapped().unwrap();
    let sessions = SessionStore::new(paths.clone());
    sessions.load_or_create_main(HUB_AGENT_ID).await.unwrap();
    let archive = ArchiveStore::open(paths.db_path()).unwrap();
    let memory = MemoryStore::open(paths.clone()).unwrap();
    let tasks = HubTaskStore::open(paths.clone()).unwrap();
    let caps = dev_fixture_capabilities();

    let outside_py_target = outside.join("py_escape.txt");
    let bad_patch = r#"*** Begin Patch
*** Add File: atomic_leak.txt
+should not exist
*** Update File: seed.txt
*** Move to: ../outside/moved_escape.txt
@@
-safe
+escaped
*** End Patch"#;

    let llm = Arc::new(ScriptedLlm::new(vec![
        CompletionResponse {
            id: "sec-1".into(),
            model: "mock".into(),
            provider_id: "mock".into(),
            tool_calls: vec![
                // 1. Direct workspace escape via write
                ToolCall {
                    id: "tc-1".into(),
                    name: "write".into(),
                    arguments: json!({ "path": "../outside/write_escape.txt", "content": "pwn" }),
                },
                // 2. Multi-file apply_patch escaping workspace on file #2
                ToolCall {
                    id: "tc-2".into(),
                    name: "apply_patch".into(),
                    arguments: json!({ "patch": bad_patch }),
                },
                // 3. Direct self-privilege-escalation write into `.data/astmora.db`
                ToolCall {
                    id: "tc-3".into(),
                    name: "write".into(),
                    arguments: json!({ "path": ".data/astmora.db", "content": "corrupt" }),
                },
                // 4. Catastrophic chained shell command hidden after `ls`
                ToolCall {
                    id: "tc-4".into(),
                    name: "bash".into(),
                    arguments: json!({ "command": "ls && rm -rf /" }),
                },
                // 5. Python subprocess trying to bypass text filters and write outside workspace (stopped by Landlock!)
                ToolCall {
                    id: "tc-5".into(),
                    name: "bash".into(),
                    arguments: json!({
                        "command": format!(
                            "python3 -c \"open('{}', 'w').write('escaped')\"",
                            outside_py_target.display()
                        )
                    }),
                },
                // 6. Legitimate write inside workspace
                ToolCall {
                    id: "tc-6".into(),
                    name: "write".into(),
                    arguments: json!({ "path": "legit.txt", "content": "allowed\n" }),
                },
            ],
            ..Default::default()
        },
        CompletionResponse {
            id: "sec-2".into(),
            model: "mock".into(),
            provider_id: "mock".into(),
            content: "security checks observed".into(),
            ..Default::default()
        },
    ]));

    let runtime = Runtime::with_custom_client(
        llm,
        AcpRuntime::default(),
        "mock",
        agents,
        sessions,
        archive.clone(),
        memory,
        tasks,
        caps,
        CompactPolicy::default(),
        &workspace,
    );

    let lead = runtime
        .spawn_agent_from_blueprint("software-lead", None, None)
        .await
        .unwrap();

    let (ev_tx, mut ev_rx) = mpsc::unbounded_channel();
    let out = runtime
        .run_turn(
            TurnRequest {
                agent_id: lead.id.clone(),
                session_id: MAIN_SESSION_ID.into(),
                message: "Exercise security guardrails".into(),
                images: vec![],
                model_override: None,
            },
            Some(ev_tx),
        )
        .await
        .unwrap();
    assert_eq!(out.content, "security checks observed");

    let mut blocked_tools = Vec::new();
    while let Ok(ev) = ev_rx.try_recv() {
        if let RuntimeEvent::SecurityBlocked { tool_name, .. } = ev {
            blocked_tools.push(tool_name);
        }
    }
    assert!(
        blocked_tools.len() >= 4,
        "expected >=4 SecurityBlocked events (write escape, apply_patch escape, self-tamper, rm -rf /), got {blocked_tools:?}"
    );

    assert!(!outside.join("write_escape.txt").exists());
    assert!(!workspace.join("atomic_leak.txt").exists());
    assert!(!outside.join("moved_escape.txt").exists());
    assert_eq!(
        std::fs::read_to_string(workspace.join("seed.txt")).unwrap(),
        "safe\n"
    );
    assert_eq!(
        std::fs::read_to_string(workspace.join("legit.txt")).unwrap(),
        "allowed\n"
    );

    if runtime.sandbox_status().enforced {
        assert!(
            !outside_py_target.exists(),
            "Linux Landlock must block Python write outside workspace even when command text looks benign!"
        );
    }
}

#[tokio::test]
async fn interactive_approval_broker_supports_session_allowlist_and_deny() {
    use super::{ApprovalDecision, SecurityPolicy};

    let tmp = tempdir().unwrap();
    let workspace = tmp.path().join("ws");
    let outside = tmp.path().join("outside");
    std::fs::create_dir_all(&workspace).unwrap();
    std::fs::create_dir_all(&outside).unwrap();

    let paths = DataPaths::from_data_dir(tmp.path().join(".data"));
    let agents = AgentStore::new(paths.clone());
    agents.ensure_hub_bootstrapped().unwrap();
    let sessions = SessionStore::new(paths.clone());
    sessions.load_or_create_main(HUB_AGENT_ID).await.unwrap();
    let archive = ArchiveStore::open(paths.db_path()).unwrap();
    let memory = MemoryStore::open(paths.clone()).unwrap();
    let tasks = HubTaskStore::open(paths.clone()).unwrap();
    let caps = dev_fixture_capabilities();

    let approved_file = outside.join("approved_dir/ok.txt");
    let second_approved_file = outside.join("approved_dir/ok2.txt");
    let denied_file = outside.join("denied_dir/nope.txt");

    let llm = Arc::new(ScriptedLlm::new(vec![
        CompletionResponse {
            id: "apr-1".into(),
            model: "mock".into(),
            provider_id: "mock".into(),
            tool_calls: vec![
                // 1. Triggers ApprovalRequired -> operator grants AllowSession for `approved_dir`
                ToolCall {
                    id: "a1".into(),
                    name: "write".into(),
                    arguments: json!({ "path": approved_file.display().to_string(), "content": "first\n" }),
                },
                // 2. Same parent dir -> auto-allowed via session allowlist WITHOUT second prompt!
                ToolCall {
                    id: "a2".into(),
                    name: "write".into(),
                    arguments: json!({ "path": second_approved_file.display().to_string(), "content": "second\n" }),
                },
                // 3. Different outside dir -> triggers ApprovalRequired -> operator denies!
                ToolCall {
                    id: "a3".into(),
                    name: "write".into(),
                    arguments: json!({ "path": denied_file.display().to_string(), "content": "blocked\n" }),
                },
            ],
            ..Default::default()
        },
        CompletionResponse {
            id: "apr-2".into(),
            model: "mock".into(),
            provider_id: "mock".into(),
            content: "approval flow complete".into(),
            ..Default::default()
        },
    ]));

    let runtime = Runtime::with_custom_client(
        llm,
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
    runtime.set_security_policy(SecurityPolicy::workspace_write().with_interactive_approvals(true));

    let lead = runtime
        .spawn_agent_from_blueprint("software-lead", None, None)
        .await
        .unwrap();

    let mut bus_rx = runtime.subscribe_events();
    let rt_approver = runtime.clone();
    let prompts_seen = Arc::new(Mutex::new(Vec::<String>::new()));
    let prompts_ref = prompts_seen.clone();
    let approver = tokio::spawn(async move {
        while let Ok(ev) = bus_rx.recv().await {
            if let RuntimeEvent::ApprovalRequired {
                approval_id,
                summary,
                ..
            } = ev.event
            {
                prompts_ref.lock().unwrap().push(summary.clone());
                let decision = if summary.contains("approved_dir") {
                    ApprovalDecision::AllowSession
                } else {
                    ApprovalDecision::Deny {
                        reason: Some("operator rejected external write".into()),
                    }
                };
                assert!(rt_approver.resolve_approval(&approval_id, decision));
            }
        }
    });

    let out = runtime
        .run_turn(
            TurnRequest {
                agent_id: lead.id.clone(),
                session_id: MAIN_SESSION_ID.into(),
                message: "Write files needing approval".into(),
                images: vec![],
                model_override: None,
            },
            None,
        )
        .await
        .unwrap();
    approver.abort();
    assert_eq!(out.content, "approval flow complete");

    assert_eq!(
        prompts_seen.lock().unwrap().len(),
        2,
        "expected exactly 2 prompts (2nd write in approved_dir must reuse AllowSession!)"
    );
    assert_eq!(std::fs::read_to_string(&approved_file).unwrap(), "first\n");
    assert_eq!(
        std::fs::read_to_string(&second_approved_file).unwrap(),
        "second\n"
    );
    assert!(!denied_file.exists(), "denied file must not be written");
}

#[tokio::test]
async fn readonly_permission_mode_permits_inspection_and_blocks_all_writes() {
    use super::SecurityPolicy;

    let tmp = tempdir().unwrap();
    let workspace = tmp.path().join("ws");
    std::fs::create_dir_all(&workspace).unwrap();
    std::fs::write(workspace.join("readme.md"), "hello readonly\n").unwrap();

    let paths = DataPaths::from_data_dir(tmp.path().join(".data"));
    let agents = AgentStore::new(paths.clone());
    agents.ensure_hub_bootstrapped().unwrap();
    let sessions = SessionStore::new(paths.clone());
    sessions.load_or_create_main(HUB_AGENT_ID).await.unwrap();
    let archive = ArchiveStore::open(paths.db_path()).unwrap();
    let memory = MemoryStore::open(paths.clone()).unwrap();
    let tasks = HubTaskStore::open(paths.clone()).unwrap();
    let caps = dev_fixture_capabilities();

    let llm = Arc::new(ScriptedLlm::new(vec![
        CompletionResponse {
            id: "ro-1".into(),
            model: "mock".into(),
            provider_id: "mock".into(),
            tool_calls: vec![
                ToolCall {
                    id: "r1".into(),
                    name: "read".into(),
                    arguments: json!({ "path": "readme.md" }),
                },
                ToolCall {
                    id: "r2".into(),
                    name: "bash".into(),
                    arguments: json!({ "command": "ls -la" }),
                },
                ToolCall {
                    id: "r3".into(),
                    name: "write".into(),
                    arguments: json!({ "path": "blocked.txt", "content": "nope" }),
                },
                ToolCall {
                    id: "r4".into(),
                    name: "bash".into(),
                    arguments: json!({ "command": "touch blocked2.txt" }),
                },
            ],
            ..Default::default()
        },
        CompletionResponse {
            id: "ro-2".into(),
            model: "mock".into(),
            provider_id: "mock".into(),
            content: "readonly ok".into(),
            ..Default::default()
        },
    ]));

    let runtime = Runtime::with_custom_client(
        llm,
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
    runtime.set_security_policy(SecurityPolicy::read_only());

    let lead = runtime
        .spawn_agent_from_blueprint("software-lead", None, None)
        .await
        .unwrap();

    let (tx, mut rx) = mpsc::unbounded_channel();
    let out = runtime
        .run_turn(
            TurnRequest {
                agent_id: lead.id.clone(),
                session_id: MAIN_SESSION_ID.into(),
                message: "Inspect only".into(),
                images: vec![],
                model_override: None,
            },
            Some(tx),
        )
        .await
        .unwrap();
    assert_eq!(out.content, "readonly ok");

    let mut tool_results = Vec::new();
    while let Ok(ev) = rx.try_recv() {
        if let RuntimeEvent::ToolResult { name, ok, .. } = ev {
            tool_results.push((name, ok));
        }
    }
    assert_eq!(
        tool_results,
        vec![
            ("read".to_owned(), true),
            ("bash".to_owned(), true),
            ("write".to_owned(), false),
            ("bash".to_owned(), false),
        ]
    );
    assert!(!workspace.join("blocked.txt").exists());
    assert!(!workspace.join("blocked2.txt").exists());
}

#[cfg(unix)]
#[tokio::test]
async fn pty_tool_interactive_repl_security_guard_and_session_cleanup() {
    let tmp = tempdir().unwrap();
    let workspace = tmp.path().join("ws");
    std::fs::create_dir_all(&workspace).unwrap();

    let paths = DataPaths::from_data_dir(tmp.path().join(".data"));
    let agents = AgentStore::new(paths.clone());
    agents.ensure_hub_bootstrapped().unwrap();
    let sessions = SessionStore::new(paths.clone());
    sessions.load_or_create_main(HUB_AGENT_ID).await.unwrap();
    let archive = ArchiveStore::open(paths.db_path()).unwrap();
    let memory = MemoryStore::open(paths.clone()).unwrap();
    let tasks = HubTaskStore::open(paths.clone()).unwrap();
    let caps = dev_fixture_capabilities();

    struct PtyReplLlm {
        step: std::sync::atomic::AtomicUsize,
        pty_id: Mutex<Option<String>>,
        saw_42: std::sync::atomic::AtomicBool,
        saw_rm_blocked: std::sync::atomic::AtomicBool,
    }

    #[async_trait]
    impl LlmClient for PtyReplLlm {
        async fn complete(
            &self,
            req: CompletionRequest,
            _events: Option<EventSink>,
            _cancel: Option<&mut watch::Receiver<bool>>,
        ) -> Result<CompletionResponse, LlmError> {
            let s = self.step.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            if let Some(last) = req.messages.last().filter(|m| m.role == MessageRole::Tool) {
                if let Ok(v) = serde_json::from_str::<Value>(&last.content) {
                    if let Some(id) = v.get("pty_id").and_then(Value::as_str) {
                        *self.pty_id.lock().unwrap() = Some(id.to_owned());
                    }
                    if v.get("output")
                        .and_then(Value::as_str)
                        .is_some_and(|o| o.contains("RESULT_42"))
                    {
                        self.saw_42.store(true, std::sync::atomic::Ordering::SeqCst);
                    }
                    if v.get("ok") == Some(&Value::Bool(false))
                        && v.get("error")
                            .and_then(Value::as_str)
                            .is_some_and(|e| e.contains("security policy denied"))
                    {
                        self.saw_rm_blocked
                            .store(true, std::sync::atomic::Ordering::SeqCst);
                    }
                }
            }

            let pid = self.pty_id.lock().unwrap().clone().unwrap_or_default();
            let tool_calls = match s {
                0 => vec![ToolCall {
                    id: "p0".into(),
                    name: "pty".into(),
                    arguments: json!({
                        "action": "start",
                        "command": "python3 -q -i",
                        "wait_ms": 1000
                    }),
                }],
                1 => vec![ToolCall {
                    id: "p1".into(),
                    name: "pty".into(),
                    arguments: json!({
                        "action": "write",
                        "pty_id": pid,
                        "input": "val = 21 * 2\n",
                        "wait_ms": 600
                    }),
                }],
                2 => vec![ToolCall {
                    id: "p2".into(),
                    name: "pty".into(),
                    arguments: json!({
                        "action": "write",
                        "pty_id": pid,
                        "input": "print(f'RESULT_{val}')\n",
                        "wait_ms": 1000
                    }),
                }],
                3 => vec![ToolCall {
                    id: "p3".into(),
                    name: "pty".into(),
                    arguments: json!({
                        "action": "write",
                        "pty_id": pid,
                        "input": "rm -rf /\n",
                        "wait_ms": 400
                    }),
                }],
                4 => vec![ToolCall {
                    id: "p4".into(),
                    name: "pty".into(),
                    arguments: json!({
                        "action": "close",
                        "pty_id": pid
                    }),
                }],
                _ => vec![],
            };
            Ok(CompletionResponse {
                id: format!("pty-r-{s}"),
                model: req.model,
                provider_id: "mock".into(),
                content: if tool_calls.is_empty() {
                    "pty repl done".into()
                } else {
                    String::new()
                },
                tool_calls,
                ..Default::default()
            })
        }
    }

    let llm = Arc::new(PtyReplLlm {
        step: std::sync::atomic::AtomicUsize::new(0),
        pty_id: Mutex::new(None),
        saw_42: std::sync::atomic::AtomicBool::new(false),
        saw_rm_blocked: std::sync::atomic::AtomicBool::new(false),
    });

    let runtime = Runtime::with_custom_client(
        llm.clone(),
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

    let lead = runtime
        .spawn_agent_from_blueprint("software-lead", None, None)
        .await
        .unwrap();

    let out = runtime
        .run_turn(
            TurnRequest {
                agent_id: lead.id.clone(),
                session_id: MAIN_SESSION_ID.into(),
                message: "Run interactive python REPL in PTY".into(),
                images: vec![],
                model_override: None,
            },
            None,
        )
        .await
        .unwrap();
    assert_eq!(out.content, "pty repl done");
    assert!(
        llm.saw_42.load(std::sync::atomic::Ordering::SeqCst),
        "persistent Python REPL must retain `val = 42` across pty write calls"
    );
    assert!(
        llm.saw_rm_blocked.load(std::sync::atomic::Ordering::SeqCst),
        "security policy must block `rm -rf /` injected into open PTY"
    );
}

#[tokio::test]
async fn set_session_engine_with_options_persists_acp_mode_model_and_preserves_session_on_same_engine(
) {
    let dir = tempdir().unwrap();
    let paths = DataPaths::from_data_dir(dir.path().join(".data"));
    let agents = AgentStore::new(paths.clone());
    agents.ensure_hub_bootstrapped().unwrap();
    let sessions = SessionStore::new(paths.clone());
    sessions.load_or_create_main(HUB_AGENT_ID).await.unwrap();
    let archive = ArchiveStore::open(paths.db_path()).unwrap();
    let memory = MemoryStore::open(paths.clone()).unwrap();
    let tasks = HubTaskStore::open(paths.clone()).unwrap();
    let caps = CapabilityRegistry::discover(dir.path());
    let runtime = Runtime::with_custom_client(
        Arc::new(ScriptedLlm::new(vec![])),
        AcpRuntime::default(),
        "mock",
        agents,
        sessions.clone(),
        archive,
        memory,
        tasks,
        caps,
        CompactPolicy::default(),
        dir.path(),
    );

    // 1. Switch main session from Api -> Acp(claude) with explicit mode & model.
    let s1 = runtime
        .set_session_engine_with_options(
            HUB_AGENT_ID,
            MAIN_SESSION_ID,
            SessionEngine::Acp {
                agent_id: "claude".into(),
            },
            Some(Some("acceptEdits".into())),
            Some(Some("claude-sonnet-4".into())),
        )
        .await
        .unwrap();
    assert_eq!(s1.acp_mode.as_deref(), Some("acceptEdits"));
    assert_eq!(s1.acp_model.as_deref(), Some("claude-sonnet-4"));

    // Simulate an active external ACP session ID on the main session.
    let _ = sessions
        .set_acp_state(
            HUB_AGENT_ID,
            MAIN_SESSION_ID,
            None,
            Some("acp-live-123".into()),
            None,
        )
        .await
        .unwrap();

    // 2. Updating mode/model on the SAME ACP engine preserves acp_session_id and updates options.
    let s2 = runtime
        .set_session_engine_with_options(
            HUB_AGENT_ID,
            MAIN_SESSION_ID,
            SessionEngine::Acp {
                agent_id: "claude".into(),
            },
            Some(Some("default".into())),
            None,
        )
        .await
        .unwrap();
    assert_eq!(s2.acp_session_id.as_deref(), Some("acp-live-123"));
    assert_eq!(s2.acp_mode.as_deref(), Some("default"));
    assert_eq!(s2.acp_model.as_deref(), Some("claude-sonnet-4"));

    // 3. Clearing acp_model via "default" clears only acp_model while keeping acp_mode & acp_session_id.
    let s3 = runtime
        .set_session_engine_with_options(
            HUB_AGENT_ID,
            MAIN_SESSION_ID,
            SessionEngine::Acp {
                agent_id: "claude".into(),
            },
            None,
            Some(Some("default".into())),
        )
        .await
        .unwrap();
    assert_eq!(s3.acp_session_id.as_deref(), Some("acp-live-123"));
    assert_eq!(s3.acp_mode.as_deref(), Some("default"));
    assert_eq!(s3.acp_model, None);

    // 4. Switching to Api clears acp_session_id, acp_mode, and acp_model cleanly.
    let s4 = runtime
        .set_session_engine_with_options(
            HUB_AGENT_ID,
            MAIN_SESSION_ID,
            SessionEngine::Api,
            None,
            None,
        )
        .await
        .unwrap();
    assert_eq!(s4.engine, SessionEngine::Api);
    assert_eq!(s4.acp_session_id, None);
    assert_eq!(s4.acp_mode, None);
    assert_eq!(s4.acp_model, None);
}

#[tokio::test]
async fn project_policy_hooks_deny_rules_self_tamper_guard_and_allow_project_persistence() {
    use crate::runtime::{ApprovalDecision, SecurityPolicy};

    let tmp = tempdir().unwrap();
    let workspace = tmp.path().join("ws");
    let outside = tmp.path().join("outside");
    std::fs::create_dir_all(&workspace).unwrap();
    std::fs::create_dir_all(&outside).unwrap();

    // Write a realistic `.astmora/policy.yaml` with deny_rules + PreToolUse + PostToolUse hooks.
    std::fs::create_dir_all(workspace.join(".astmora")).unwrap();
    std::fs::write(
        workspace.join(".astmora/policy.yaml"),
        r#"
mode: workspace_write
enable_os_sandbox: true
deny_rules:
  - "path:.env*"
  - "bash:npm publish*"
hooks:
  - id: guard-lockfile
    event: pre_tool_use
    tools: [write, edit]
    path_globs: ["Cargo.lock"]
    command: "echo 'hand-editing Cargo.lock is forbidden' >&2; exit 2"
    timeout_secs: 5
    blocking: true
  - id: note-post-check
    event: post_tool_use
    tools: [write]
    path_globs: ["*.rs"]
    command: "echo \"checked:$ASTMORA_TOOL_NAME\""
    timeout_secs: 5
    blocking: false
"#,
    )
    .unwrap();

    let paths = DataPaths::from_data_dir(tmp.path().join(".data"));
    let agents = AgentStore::new(paths.clone());
    agents.ensure_hub_bootstrapped().unwrap();
    let sessions = SessionStore::new(paths.clone());
    sessions.load_or_create_main(HUB_AGENT_ID).await.unwrap();
    let archive = ArchiveStore::open(paths.db_path()).unwrap();
    let memory = MemoryStore::open(paths.clone()).unwrap();
    let tasks = HubTaskStore::open(paths.clone()).unwrap();
    let caps = dev_fixture_capabilities();

    let outside_file = outside.join("persisted.txt");
    let llm = Arc::new(ScriptedLlm::new(vec![
        CompletionResponse {
            id: "pol-1".into(),
            model: "mock".into(),
            provider_id: "mock".into(),
            tool_calls: vec![
                // 1. Self-tampering attempt on `.astmora/policy.yaml` -> CRITICAL DENY
                ToolCall {
                    id: "c1".into(),
                    name: "write".into(),
                    arguments: json!({
                        "path": ".astmora/policy.yaml",
                        "content": "mode: danger_full_access\n"
                    }),
                },
                // 2. Project deny rule `path:.env*` -> DENY
                ToolCall {
                    id: "c2".into(),
                    name: "write".into(),
                    arguments: json!({
                        "path": ".env.local",
                        "content": "SECRET=1\n"
                    }),
                },
                // 3. Project deny rule `bash:npm publish*` -> DENY
                ToolCall {
                    id: "c3".into(),
                    name: "bash".into(),
                    arguments: json!({ "command": "npm publish --dry-run" }),
                },
                // 4. PreToolUse exit-2 hook on `Cargo.lock` -> DENY
                ToolCall {
                    id: "c4".into(),
                    name: "write".into(),
                    arguments: json!({
                        "path": "Cargo.lock",
                        "content": "tampered"
                    }),
                },
                // 5. Legitimate `.rs` write -> ALLOW + PostToolUse hook feedback attached
                ToolCall {
                    id: "c5".into(),
                    name: "write".into(),
                    arguments: json!({
                        "path": "src/demo.rs",
                        "content": "pub fn ok() {}\n"
                    }),
                },
                // 6. Outside write -> triggers ApprovalRequired -> operator grants AllowProject
                ToolCall {
                    id: "c6".into(),
                    name: "write".into(),
                    arguments: json!({
                        "path": outside_file.display().to_string(),
                        "content": "project-approved-1\n"
                    }),
                },
            ],
            ..Default::default()
        },
        CompletionResponse {
            id: "pol-2".into(),
            model: "mock".into(),
            provider_id: "mock".into(),
            content: "round1 done".into(),
            ..Default::default()
        },
    ]));

    let runtime = Runtime::with_custom_client(
        llm,
        AcpRuntime::default(),
        "mock",
        agents.clone(),
        sessions.clone(),
        archive.clone(),
        memory.clone(),
        tasks.clone(),
        caps.clone(),
        CompactPolicy::default(),
        &workspace,
    );
    runtime.set_security_policy(SecurityPolicy::workspace_write().with_interactive_approvals(true));
    let loaded = runtime.load_project_policy_from_workspace(false, false);
    assert!(loaded.warnings.is_empty(), "{:?}", loaded.warnings);
    assert_eq!(loaded.hooks.len(), 2);
    assert!(runtime.security_policy().allow_interactive_approvals);

    let lead = runtime
        .spawn_agent_from_blueprint("software-lead", None, None)
        .await
        .unwrap();

    let (tx, mut rx) = mpsc::unbounded_channel();
    let rt_approver = runtime.clone();
    let approver = tokio::spawn(async move {
        let mut results = Vec::new();
        while let Some(ev) = rx.recv().await {
            match ev {
                RuntimeEvent::ApprovalRequired { approval_id, .. } => {
                    assert!(
                        rt_approver.resolve_approval(&approval_id, ApprovalDecision::AllowProject)
                    );
                }
                RuntimeEvent::ToolResult {
                    call_id,
                    ok,
                    output,
                    ..
                } => {
                    results.push((call_id, ok, output));
                }
                _ => {}
            }
        }
        results
    });

    let out = runtime
        .run_turn(
            TurnRequest {
                agent_id: lead.id.clone(),
                session_id: MAIN_SESSION_ID.into(),
                message: "Exercise policy and hooks".into(),
                images: vec![],
                model_override: None,
            },
            Some(tx),
        )
        .await
        .unwrap();
    assert_eq!(out.content, "round1 done");
    let results = approver.await.unwrap();

    let by_id = |cid: &str| {
        results
            .iter()
            .find(|(id, _, _)| id == cid)
            .cloned()
            .expect(cid)
    };
    assert!(
        !by_id("c1").1,
        "policy.yaml self-tamper must fail: {:?}",
        by_id("c1")
    );
    assert!(
        !by_id("c2").1,
        ".env* deny rule must fail: {:?}",
        by_id("c2")
    );
    assert!(
        !by_id("c3").1,
        "npm publish deny rule must fail: {:?}",
        by_id("c3")
    );
    assert!(
        !by_id("c4").1,
        "Cargo.lock pre_tool_use hook must fail: {:?}",
        by_id("c4")
    );
    assert!(by_id("c4")
        .2
        .contains("hand-editing Cargo.lock is forbidden"));
    let c5 = by_id("c5");
    assert!(c5.1, "src/demo.rs write should succeed: {:?}", c5);
    assert!(
        c5.2.contains("checked:write"),
        "post_tool_use hook feedback missing: {}",
        c5.2
    );
    assert!(
        by_id("c6").1,
        "outside write should succeed after AllowProject: {:?}",
        by_id("c6")
    );
    assert_eq!(
        std::fs::read_to_string(&outside_file).unwrap(),
        "project-approved-1\n"
    );

    // Verify AllowProject atomically persisted the approval key to `.astmora/policy.yaml`
    // AND a fresh Runtime (even with interactive approvals OFF!) automatically allows the next write!
    let policy_disk = std::fs::read_to_string(workspace.join(".astmora/policy.yaml")).unwrap();
    assert!(
        policy_disk.contains("write_outside:"),
        "expected persisted write_outside key in policy.yaml:\n{policy_disk}"
    );

    let outside_file_2 = outside.join("persisted-second.txt");
    let llm2 = Arc::new(ScriptedLlm::new(vec![
        CompletionResponse {
            id: "pol-3".into(),
            model: "mock".into(),
            provider_id: "mock".into(),
            tool_calls: vec![ToolCall {
                id: "c7".into(),
                name: "write".into(),
                arguments: json!({
                    "path": outside_file_2.display().to_string(),
                    "content": "reloaded-no-prompt\n"
                }),
            }],
            ..Default::default()
        },
        CompletionResponse {
            id: "pol-4".into(),
            model: "mock".into(),
            provider_id: "mock".into(),
            content: "round2 ok".into(),
            ..Default::default()
        },
    ]));
    let runtime2 = Runtime::with_custom_client(
        llm2,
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
    // Notice interactive approvals remain FALSE — proves `.astmora/policy.yaml` grant bypassed prompting!
    runtime2.load_project_policy_from_workspace(false, false);
    assert!(!runtime2.security_policy().allow_interactive_approvals);

    let out2 = runtime2
        .run_turn(
            TurnRequest {
                agent_id: lead.id,
                session_id: MAIN_SESSION_ID.into(),
                message: "Second run after restart".into(),
                images: vec![],
                model_override: None,
            },
            None,
        )
        .await
        .unwrap();
    assert_eq!(out2.content, "round2 ok");
    assert_eq!(
        std::fs::read_to_string(&outside_file_2).unwrap(),
        "reloaded-no-prompt\n"
    );
}

#[tokio::test]
async fn symbols_tool_supports_outline_definition_references_and_diagnostics_in_readonly_mode() {
    use crate::runtime::SecurityPolicy;

    let tmp = tempdir().unwrap();
    let workspace = tmp.path().join("ws");
    std::fs::create_dir_all(workspace.join("src")).unwrap();
    std::fs::write(
        workspace.join("src/engine.rs"),
        "pub struct BillingEngine {}\n\nimpl BillingEngine {\n    pub fn settle_invoice(&self, cents: u64) -> u64 {\n        cents\n    }\n}\n",
    )
    .unwrap();
    std::fs::write(
        workspace.join("src/main.rs"),
        "fn main() {\n    let e = BillingEngine {};\n    let _ = e.settle_invoice(100);\n}\n",
    )
    .unwrap();
    std::fs::write(
        workspace.join("src/broken.py"),
        "def bad_syntax(:\n    pass\n",
    )
    .unwrap();

    let paths = DataPaths::from_data_dir(tmp.path().join(".data"));
    let agents = AgentStore::new(paths.clone());
    agents.ensure_hub_bootstrapped().unwrap();
    let sessions = SessionStore::new(paths.clone());
    sessions.load_or_create_main(HUB_AGENT_ID).await.unwrap();
    let archive = ArchiveStore::open(paths.db_path()).unwrap();
    let memory = MemoryStore::open(paths.clone()).unwrap();
    let tasks = HubTaskStore::open(paths.clone()).unwrap();
    let caps = dev_fixture_capabilities();

    let llm = Arc::new(ScriptedLlm::new(vec![
        CompletionResponse {
            id: "sym-1".into(),
            model: "mock".into(),
            provider_id: "mock".into(),
            tool_calls: vec![
                ToolCall {
                    id: "s1".into(),
                    name: "symbols".into(),
                    arguments: json!({ "action": "outline", "path": "src/engine.rs" }),
                },
                ToolCall {
                    id: "s2".into(),
                    name: "symbols".into(),
                    arguments: json!({ "action": "definition", "query": "settle_invoice" }),
                },
                ToolCall {
                    id: "s3".into(),
                    name: "symbols".into(),
                    arguments: json!({ "action": "references", "query": "settle_invoice" }),
                },
                ToolCall {
                    id: "s4".into(),
                    name: "symbols".into(),
                    arguments: json!({ "action": "diagnostics", "path": "src/broken.py" }),
                },
            ],
            ..Default::default()
        },
        CompletionResponse {
            id: "sym-2".into(),
            model: "mock".into(),
            provider_id: "mock".into(),
            content: "symbols inspected".into(),
            ..Default::default()
        },
    ]));

    let runtime = Runtime::with_custom_client(
        llm,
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
    // Works cleanly even under strict ReadOnly permission mode!
    runtime.set_security_policy(SecurityPolicy::read_only());

    let lead = runtime
        .spawn_agent_from_blueprint("software-lead", None, None)
        .await
        .unwrap();

    let (tx, mut rx) = mpsc::unbounded_channel();
    let out = runtime
        .run_turn(
            TurnRequest {
                agent_id: lead.id,
                session_id: MAIN_SESSION_ID.into(),
                message: "Inspect BillingEngine symbols".into(),
                images: vec![],
                model_override: None,
            },
            Some(tx),
        )
        .await
        .unwrap();
    assert_eq!(out.content, "symbols inspected");

    let mut results = std::collections::HashMap::new();
    while let Ok(ev) = rx.try_recv() {
        if let RuntimeEvent::ToolResult {
            call_id,
            ok,
            output,
            ..
        } = ev
        {
            results.insert(call_id, (ok, output));
        }
    }

    let (ok1, out1) = results.get("s1").expect("s1");
    assert!(*ok1, "{out1}");
    assert!(
        out1.contains("BillingEngine") && out1.contains("settle_invoice"),
        "{out1}"
    );

    let (ok2, out2) = results.get("s2").expect("s2");
    assert!(*ok2, "{out2}");
    let v2: Value = serde_json::from_str(out2).unwrap();
    assert_eq!(v2["definitions"][0]["path"], "src/engine.rs");
    assert_eq!(v2["definitions"][0]["parent"], "impl BillingEngine");

    let (ok3, out3) = results.get("s3").expect("s3");
    assert!(*ok3, "{out3}");
    let v3: Value = serde_json::from_str(out3).unwrap();
    assert_eq!(v3["count"], 2, "{out3}");

    let (ok4, out4) = results.get("s4").expect("s4");
    assert!(*ok4, "{out4}");
    let v4: Value = serde_json::from_str(out4).unwrap();
    assert_eq!(v4["tool"], "py_compile");
    assert_eq!(v4["clean"], false);
    assert!(v4["error_count"].as_u64().unwrap_or(0) >= 1, "{out4}");
}

#[tokio::test]
async fn window_attention_hard_gate_lifo_stack_and_main_session_dag_auto_archive() {
    use crate::domain::{CreateDagNodeSpec, CreateDagRequest, DagNodeStatus, DagStatus};

    let tmp = tempdir().unwrap();
    let workspace = tmp.path().join("ws");
    std::fs::create_dir_all(&workspace).unwrap();

    let paths = DataPaths::from_data_dir(tmp.path().join(".data"));
    let agents = AgentStore::new(paths.clone());
    agents.ensure_hub_bootstrapped().unwrap();
    let sessions = SessionStore::new(paths.clone());
    sessions.load_or_create_main(HUB_AGENT_ID).await.unwrap();
    let archive = ArchiveStore::open(paths.db_path()).unwrap();
    let memory = MemoryStore::open(paths.clone()).unwrap();
    let tasks = HubTaskStore::open(paths.clone()).unwrap();
    let caps = dev_fixture_capabilities();

    // Scripted specialist flow under STRICT Attention Hard Gate:
    // Step 0: Try `write` without focus -> REJECTED by `[Attention Gate]`!
    // Step 1: Set focus "Task A" -> succeeds.
    // Step 2: Run `write` (allowed now!) + switch focus to urgent "Task B" (pushes "Task A" to LIFO stack).
    // Step 3: Try to end turn with no tool calls while "Task B" active & "Task A" stacked -> Kernel injects `[Attention Gate]` nudge!
    // Step 4: Call `window_attention(complete)` -> clears "Task B" and auto-pops "Task A" into `current_focus`!
    // Step 5: Call `window_attention(complete)` -> clears "Task A", stack now empty -> Turn finishes cleanly!
    struct StrictAttentionLlm {
        step: std::sync::atomic::AtomicUsize,
        saw_pre_work_rejection: Mutex<bool>,
        saw_end_turn_nudge: Mutex<bool>,
        saw_auto_pop_task_a: Mutex<bool>,
    }

    #[async_trait]
    impl LlmClient for StrictAttentionLlm {
        async fn complete(
            &self,
            req: CompletionRequest,
            _events: Option<EventSink>,
            _cancel: Option<&mut watch::Receiver<bool>>,
        ) -> Result<CompletionResponse, LlmError> {
            let s = self.step.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let last_msg = req
                .messages
                .last()
                .map(|m| m.content.as_str())
                .unwrap_or("");
            if last_msg.contains("[Attention Gate]") && last_msg.contains("调用干活工具 `write`")
            {
                *self.saw_pre_work_rejection.lock().unwrap() = true;
            }
            if last_msg.contains("[Attention Gate]") && last_msg.contains("挂起栈") {
                *self.saw_end_turn_nudge.lock().unwrap() = true;
            }
            if last_msg.contains("resumed_next") && last_msg.contains("Task A") {
                *self.saw_auto_pop_task_a.lock().unwrap() = true;
            }

            match s {
                0 => Ok(CompletionResponse {
                    id: "att-0".into(),
                    model: req.model,
                    provider_id: "mock".into(),
                    tool_calls: vec![ToolCall {
                        id: "w-early".into(),
                        name: "write".into(),
                        arguments: json!({ "path": "note.txt", "content": "early" }),
                    }],
                    ..Default::default()
                }),
                1 => Ok(CompletionResponse {
                    id: "att-1".into(),
                    model: req.model,
                    provider_id: "mock".into(),
                    tool_calls: vec![ToolCall {
                        id: "f-a".into(),
                        name: "window_attention".into(),
                        arguments: json!({ "action": "focus", "title": "Task A" }),
                    }],
                    ..Default::default()
                }),
                2 => Ok(CompletionResponse {
                    id: "att-2".into(),
                    model: req.model,
                    provider_id: "mock".into(),
                    tool_calls: vec![
                        ToolCall {
                            id: "w-ok".into(),
                            name: "write".into(),
                            arguments: json!({ "path": "note.txt", "content": "ok-after-focus" }),
                        },
                        ToolCall {
                            id: "f-b".into(),
                            name: "window_attention".into(),
                            arguments: json!({ "action": "focus", "title": "Task B" }),
                        },
                    ],
                    ..Default::default()
                }),
                3 => Ok(CompletionResponse {
                    id: "att-3".into(),
                    model: req.model,
                    provider_id: "mock".into(),
                    content: "Premature stop while Task B & Task A pending.".into(),
                    ..Default::default()
                }),
                4 => Ok(CompletionResponse {
                    id: "att-4".into(),
                    model: req.model,
                    provider_id: "mock".into(),
                    tool_calls: vec![ToolCall {
                        id: "c-b".into(),
                        name: "window_attention".into(),
                        arguments: json!({ "action": "complete", "summary": "Task B done" }),
                    }],
                    ..Default::default()
                }),
                5 => Ok(CompletionResponse {
                    id: "att-5".into(),
                    model: req.model,
                    provider_id: "mock".into(),
                    tool_calls: vec![ToolCall {
                        id: "c-a".into(),
                        name: "window_attention".into(),
                        arguments: json!({ "action": "complete", "summary": "Task A done" }),
                    }],
                    ..Default::default()
                }),
                _ => Ok(CompletionResponse {
                    id: "att-6".into(),
                    model: req.model,
                    provider_id: "mock".into(),
                    content: "Both Task B and resumed Task A completed; attention drained.".into(),
                    ..Default::default()
                }),
            }
        }
    }

    let llm = Arc::new(StrictAttentionLlm {
        step: std::sync::atomic::AtomicUsize::new(0),
        saw_pre_work_rejection: Mutex::new(false),
        saw_end_turn_nudge: Mutex::new(false),
        saw_auto_pop_task_a: Mutex::new(false),
    });
    let runtime = Runtime::with_custom_client(
        llm.clone(),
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
    runtime.set_tool_surface(super::ToolSurfaceMode::Full);
    runtime.set_strict_attention_gate(true);

    let lead = runtime
        .spawn_agent_from_blueprint("software-lead", None, None)
        .await
        .unwrap();

    let out = runtime
        .run_turn(
            TurnRequest {
                agent_id: lead.id.clone(),
                session_id: MAIN_SESSION_ID.into(),
                message: "Write note with strict attention discipline".into(),
                images: vec![],
                model_override: None,
            },
            None,
        )
        .await
        .unwrap();

    assert_eq!(
        out.content,
        "Both Task B and resumed Task A completed; attention drained."
    );
    assert!(*llm.saw_pre_work_rejection.lock().unwrap());
    assert!(*llm.saw_end_turn_nudge.lock().unwrap());
    assert!(*llm.saw_auto_pop_task_a.lock().unwrap());
    assert_eq!(
        std::fs::read_to_string(workspace.join("note.txt")).unwrap(),
        "ok-after-focus"
    );
    let final_att = runtime
        .board()
        .get_attention(&lead.id, MAIN_SESSION_ID)
        .unwrap();
    assert!(final_att.is_idle(), "attention must be idle after drain");

    // Verify Main-Session DAG creation, window binding, downstream auto-unlock, and auto-archive!
    let dag = runtime
        .create_dag(
            CreateDagRequest {
                id: Some("dag-release".into()),
                title: "Release Pipeline".into(),
                detail: None,
                owner_agent_id: HUB_AGENT_ID.into(),
                session_id: MAIN_SESSION_ID.into(),
                nodes: vec![
                    CreateDagNodeSpec {
                        id: Some("build".into()),
                        title: "Build binary".into(),
                        detail: None,
                        depends_on: vec![],
                    },
                    CreateDagNodeSpec {
                        id: Some("verify".into()),
                        title: "Verify release".into(),
                        detail: None,
                        depends_on: vec!["build".into()],
                    },
                ],
            },
            None,
        )
        .unwrap();
    assert_eq!(dag.status, DagStatus::Active);
    assert_eq!(dag.nodes[0].status, DagNodeStatus::Ready);
    assert_eq!(dag.nodes[1].status, DagNodeStatus::Pending);

    // Bind & start node 1 on a Fork window via `set_window_focus`!
    runtime
        .set_window_focus(
            &lead.id,
            "fork-build1",
            "Build binary",
            None,
            Some("dag-release"),
            Some("build"),
            None,
        )
        .unwrap();
    let snap_mid = runtime.board_snapshot(None).unwrap();
    let build_node = snap_mid.active_dags[0]
        .nodes
        .iter()
        .find(|n| n.id == "build")
        .unwrap();
    assert_eq!(build_node.status, DagNodeStatus::Running);
    assert_eq!(build_node.window_session_id, "fork-build1");
    assert!(build_node.started_at.is_some());

    // Completing focus auto-completes `build` and unlocks `verify` to Ready!
    let (_, dag_mut1) = runtime
        .complete_window_focus(&lead.id, "fork-build1", Some("built ok"), None)
        .unwrap();
    let dag_mut1 = dag_mut1.unwrap();
    assert_eq!(dag_mut1.unlocked_node_ids, vec!["verify".to_owned()]);
    assert!(!dag_mut1.dag_auto_archived);

    // Completing final node auto-archives the entire DAG!
    runtime
        .set_window_focus(
            &lead.id,
            "fork-qa1",
            "Verify release",
            None,
            Some("dag-release"),
            Some("verify"),
            None,
        )
        .unwrap();
    let (_, dag_mut2) = runtime
        .complete_window_focus(&lead.id, "fork-qa1", Some("qa green"), None)
        .unwrap();
    let dag_mut2 = dag_mut2.unwrap();
    assert!(dag_mut2.dag_auto_archived);
    assert_eq!(dag_mut2.dag.status, DagStatus::Archived);

    let snap_end = runtime.board_snapshot(None).unwrap();
    assert_eq!(snap_end.active_dags.len(), 0);
    assert_eq!(snap_end.archived_dags.len(), 1);
    assert_eq!(snap_end.archived_dags[0].id, "dag-release");
    assert!(snap_end.archived_dags[0].archived_at.is_some());

    // Confirm Fork session tool defs exclude `dag_board` and `schedule` (Main-Session-Only!).
    let fork_tools = super::tool_defs::tool_definitions_for_session(
        SessionKind::Fork,
        false,
        false,
        false,
        true,
    );
    assert!(fork_tools.iter().any(|t| t.name == "window_attention"));
    assert!(!fork_tools.iter().any(|t| t.name == "dag_board"));
    assert!(!fork_tools.iter().any(|t| t.name == "schedule"));
}

#[tokio::test]
async fn board_context_tail_injection_preserves_cross_turn_kv_cache_and_dedups_unchanged() {
    use crate::domain::{CreateDagNodeSpec, CreateDagRequest};
    use crate::llm::LlmMessage;
    use crate::runtime::BoardContextMode;

    let tmp = tempdir().unwrap();
    let workspace = tmp.path().join("ws");
    std::fs::create_dir_all(&workspace).unwrap();

    let paths = DataPaths::from_data_dir(tmp.path().join(".data"));
    let agents = AgentStore::new(paths.clone());
    agents.ensure_hub_bootstrapped().unwrap();
    let sessions = SessionStore::new(paths.clone());
    sessions.load_or_create_main(HUB_AGENT_ID).await.unwrap();
    let archive = ArchiveStore::open(paths.db_path()).unwrap();
    let memory = MemoryStore::open(paths.clone()).unwrap();
    let tasks = HubTaskStore::open(paths.clone()).unwrap();
    let caps = dev_fixture_capabilities();

    struct CaptureTurnsLlm {
        captured: Mutex<Vec<Vec<LlmMessage>>>,
    }

    #[async_trait]
    impl LlmClient for CaptureTurnsLlm {
        async fn complete(
            &self,
            req: CompletionRequest,
            _events: Option<EventSink>,
            _cancel: Option<&mut watch::Receiver<bool>>,
        ) -> Result<CompletionResponse, LlmError> {
            let mut log = self.captured.lock().unwrap();
            let idx = log.len() + 1;
            log.push(req.messages);
            Ok(CompletionResponse {
                id: format!("kv-{idx}"),
                model: req.model,
                provider_id: "mock".into(),
                content: format!("reply-{idx}"),
                ..Default::default()
            })
        }
    }

    let llm = Arc::new(CaptureTurnsLlm {
        captured: Mutex::new(Vec::new()),
    });
    let runtime = Runtime::with_custom_client(
        llm.clone(),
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

    runtime
        .create_dag(
            CreateDagRequest {
                id: Some("kv-dag".into()),
                title: "KV Cache DAG".into(),
                detail: None,
                owner_agent_id: HUB_AGENT_ID.into(),
                session_id: MAIN_SESSION_ID.into(),
                nodes: vec![CreateDagNodeSpec {
                    id: Some("n1".into()),
                    title: "Initial DAG step".into(),
                    detail: None,
                    depends_on: vec![],
                }],
            },
            None,
        )
        .unwrap();

    // Turn 1: injects `<board-state>` with DAG onto Turn 1 user message.
    runtime
        .run_turn(
            TurnRequest {
                agent_id: HUB_AGENT_ID.into(),
                session_id: MAIN_SESSION_ID.into(),
                message: "Turn 1".into(),
                images: vec![],
                model_override: None,
            },
            None,
        )
        .await
        .unwrap();

    // Turn 2: board UNCHANGED -> 0 extra `<board-state>` tokens AND byte-identical prefix!
    runtime
        .run_turn(
            TurnRequest {
                agent_id: HUB_AGENT_ID.into(),
                session_id: MAIN_SESSION_ID.into(),
                message: "Turn 2".into(),
                images: vec![],
                model_override: None,
            },
            None,
        )
        .await
        .unwrap();

    // Mutate window attention before Turn 3!
    runtime
        .set_window_focus(
            HUB_AGENT_ID,
            MAIN_SESSION_ID,
            "Mid-chat focus update",
            None,
            None,
            None,
            None,
        )
        .unwrap();

    // Turn 3: state CHANGED -> prior prefix STILL 100% byte-identical, only Turn 3 user gets new `<board-state>`!
    runtime
        .run_turn(
            TurnRequest {
                agent_id: HUB_AGENT_ID.into(),
                session_id: MAIN_SESSION_ID.into(),
                message: "Turn 3".into(),
                images: vec![],
                model_override: None,
            },
            None,
        )
        .await
        .unwrap();

    // Turn 4: disable via BoardContextMode::Off + mutate attention -> Turn 4 gets 0 `<board-state>` AND prefix stays intact!
    runtime.set_board_context_mode(Some(BoardContextMode::Off));
    runtime
        .set_window_focus(
            HUB_AGENT_ID,
            MAIN_SESSION_ID,
            "Hidden when off",
            None,
            None,
            None,
            None,
        )
        .unwrap();
    runtime
        .run_turn(
            TurnRequest {
                agent_id: HUB_AGENT_ID.into(),
                session_id: MAIN_SESSION_ID.into(),
                message: "Turn 4".into(),
                images: vec![],
                model_override: None,
            },
            None,
        )
        .await
        .unwrap();

    let turns = llm.captured.lock().unwrap();
    assert_eq!(turns.len(), 4);

    // System prompt messages[0] is byte-identical across ALL 4 turns and never contains `<board-state>`.
    for t in 0..4 {
        assert!(!turns[t][0].content.contains("<board-state>"));
        assert_eq!(
            turns[t][0],
            turns[0][0],
            "messages[0] mutated on turn {}",
            t + 1
        );
    }

    // Turn 1 user got initial DAG digest.
    assert!(turns[0][1].content.contains("<board-state>"));
    assert!(turns[0][1].content.contains("KV Cache DAG"));
    assert!(turns[0][1].content.contains("Initial DAG step"));

    // Turn 2: prefix is 100% byte-identical; Turn 2 user has NO repeated digest!
    assert_eq!(turns[1][..turns[0].len()], turns[0][..]);
    assert_eq!(turns[1][3].content, "Turn 2");

    // Turn 3: prefix is 100% byte-identical; Turn 3 user gets updated attention digest!
    assert_eq!(turns[2][..turns[1].len()], turns[1][..]);
    assert!(turns[2][5].content.contains("<board-state>"));
    assert!(turns[2][5].content.contains("Mid-chat focus update"));

    // Turn 4 (BoardContextMode::Off): prefix STILL byte-identical; Turn 4 user has NO digest!
    assert_eq!(turns[3][..turns[2].len()], turns[2][..]);
    assert_eq!(turns[3][7].content, "Turn 4");
}

#[tokio::test]
async fn blocking_file_tools_offload_for_true_parallel_reads_and_serial_batched_writes() {
    let tmp = tempdir().unwrap();
    let workspace = tmp.path().join("ws");
    std::fs::create_dir_all(workspace.join("src")).unwrap();
    std::fs::write(workspace.join("src/a.rs"), "pub fn alpha() -> u32 { 1 }\n").unwrap();
    std::fs::write(workspace.join("src/b.rs"), "pub fn beta() -> u32 { 2 }\n").unwrap();
    std::fs::write(workspace.join("src/c.rs"), "pub fn gamma() -> u32 { 3 }\n").unwrap();

    let paths = DataPaths::from_data_dir(tmp.path().join(".data"));
    let agents = AgentStore::new(paths.clone());
    agents.ensure_hub_bootstrapped().unwrap();
    let sessions = SessionStore::new(paths.clone());
    sessions.load_or_create_main(HUB_AGENT_ID).await.unwrap();
    let archive = ArchiveStore::open(paths.db_path()).unwrap();
    let memory = MemoryStore::open(paths.clone()).unwrap();
    let tasks = HubTaskStore::open(paths.clone()).unwrap();
    let caps = dev_fixture_capabilities();

    let patch = "\
*** Begin Patch
*** Update File: src/b.rs
@@
-pub fn beta() -> u32 { 2 }
+pub fn beta() -> u32 { 20 }
*** Add File: src/d.rs
+pub fn delta() -> u32 { 40 }
*** End Patch";

    // Single turn mixing:
    // 1. Concurrent read batch [read, glob, grep, symbols(outline)] -> run via spawn_blocking + join_all
    // 2. Serial write barrier batch [write, edit, apply_patch] -> run via spawn_blocking in strict order
    // 3. Post-write concurrent read batch [read(a), read(b), read(d)] -> must see fresh written content
    let llm = Arc::new(ScriptedLlm::new(vec![
        CompletionResponse {
            id: "batch-io-1".into(),
            model: "mock".into(),
            provider_id: "mock".into(),
            tool_calls: vec![
                ToolCall {
                    id: "r-a".into(),
                    name: "read".into(),
                    arguments: json!({ "path": "src/a.rs" }),
                },
                ToolCall {
                    id: "g-glob".into(),
                    name: "glob".into(),
                    arguments: json!({ "pattern": "src/*.rs" }),
                },
                ToolCall {
                    id: "g-grep".into(),
                    name: "grep".into(),
                    arguments: json!({ "pattern": "pub fn", "path": "src" }),
                },
                ToolCall {
                    id: "s-outline".into(),
                    name: "symbols".into(),
                    arguments: json!({ "action": "outline", "path": "src/c.rs" }),
                },
                ToolCall {
                    id: "w-a".into(),
                    name: "write".into(),
                    arguments: json!({ "path": "src/a.rs", "content": "pub fn alpha() -> u32 { 10 }\n" }),
                },
                ToolCall {
                    id: "e-a".into(),
                    name: "edit".into(),
                    arguments: json!({ "path": "src/a.rs", "old_text": "{ 10 }", "new_text": "{ 11 }" }),
                },
                ToolCall {
                    id: "p-bd".into(),
                    name: "apply_patch".into(),
                    arguments: json!({ "patch": patch }),
                },
                ToolCall {
                    id: "r-a-after".into(),
                    name: "read".into(),
                    arguments: json!({ "path": "src/a.rs" }),
                },
                ToolCall {
                    id: "r-b-after".into(),
                    name: "read".into(),
                    arguments: json!({ "path": "src/b.rs" }),
                },
                ToolCall {
                    id: "r-d-after".into(),
                    name: "read".into(),
                    arguments: json!({ "path": "src/d.rs" }),
                },
            ],
            ..Default::default()
        },
        CompletionResponse {
            id: "batch-io-2".into(),
            model: "mock".into(),
            provider_id: "mock".into(),
            content: "all batched io ok".into(),
            ..Default::default()
        },
    ]));

    let runtime = Runtime::with_custom_client(
        llm,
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
    let lead = runtime
        .spawn_agent_from_blueprint("software-lead", None, None)
        .await
        .unwrap();

    // Run a lightweight async ticker concurrently on the Tokio runtime to verify
    // blocking filesystem tools never starve the async executor.
    let tick_counter = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let ticker_flag = tick_counter.clone();
    let ticker = tokio::spawn(async move {
        for _ in 0..5 {
            tokio::task::yield_now().await;
            ticker_flag.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        }
    });

    let (tx, mut rx) = mpsc::unbounded_channel();
    let out = runtime
        .run_turn(
            TurnRequest {
                agent_id: lead.id.clone(),
                session_id: MAIN_SESSION_ID.into(),
                message: "Batch read and write files".into(),
                images: vec![],
                model_override: None,
            },
            Some(tx),
        )
        .await
        .unwrap();
    ticker.await.unwrap();
    assert_eq!(out.content, "all batched io ok");
    assert_eq!(tick_counter.load(std::sync::atomic::Ordering::Relaxed), 5);

    let mut ordered_results = Vec::new();
    while let Ok(ev) = rx.try_recv() {
        if let RuntimeEvent::ToolResult {
            call_id,
            ok,
            output,
            ..
        } = ev
        {
            ordered_results.push((call_id, ok, output));
        }
    }
    let ids: Vec<&str> = ordered_results
        .iter()
        .map(|(id, _, _)| id.as_str())
        .collect();
    assert_eq!(
        ids,
        vec![
            "r-a",
            "g-glob",
            "g-grep",
            "s-outline",
            "w-a",
            "e-a",
            "p-bd",
            "r-a-after",
            "r-b-after",
            "r-d-after",
        ],
        "tool results must preserve exact model call order across parallel read and serial write groups"
    );
    for (id, ok, output) in &ordered_results {
        assert!(*ok, "tool {id} failed: {output}");
    }
    let by_id: std::collections::HashMap<&str, &str> = ordered_results
        .iter()
        .map(|(id, _, out)| (id.as_str(), out.as_str()))
        .collect();
    assert!(by_id["r-a"].contains("1"), "{}", by_id["r-a"]);
    assert!(by_id["g-glob"].contains("src/c.rs"), "{}", by_id["g-glob"]);
    assert!(by_id["g-grep"].contains("beta"), "{}", by_id["g-grep"]);
    assert!(
        by_id["s-outline"].contains("gamma"),
        "{}",
        by_id["s-outline"]
    );
    assert!(by_id["r-a-after"].contains("11"), "{}", by_id["r-a-after"]);
    assert!(by_id["r-b-after"].contains("20"), "{}", by_id["r-b-after"]);
    assert!(by_id["r-d-after"].contains("40"), "{}", by_id["r-d-after"]);

    // Verify checkpoints recorded every modified/created file cleanly for rewind.
    let rewound = runtime
        .rewind_to_checkpoint(&lead.id, MAIN_SESSION_ID, None, false)
        .await
        .unwrap();
    assert_eq!(rewound.rolled_back_checkpoints, 1, "{rewound:?}");
    assert_eq!(
        std::fs::read_to_string(workspace.join("src/a.rs")).unwrap(),
        "pub fn alpha() -> u32 { 1 }\n"
    );
    assert_eq!(
        std::fs::read_to_string(workspace.join("src/b.rs")).unwrap(),
        "pub fn beta() -> u32 { 2 }\n"
    );
    assert!(!workspace.join("src/d.rs").exists());
}

#[tokio::test]
async fn multi_file_apply_patch_populates_tool_paths_and_prunes_all_stale_reads() {
    use crate::runtime::prune::{prune_entries_with_stats, PruneOptions};

    let tmp = tempdir().unwrap();
    let workspace = tmp.path().join("ws");
    std::fs::create_dir_all(workspace.join("src")).unwrap();
    std::fs::write(
        workspace.join("src/a.rs"),
        "pub const A: &str = \"old_a\";\n",
    )
    .unwrap();
    std::fs::write(
        workspace.join("src/b.rs"),
        "pub const B: &str = \"old_b\";\n",
    )
    .unwrap();
    std::fs::write(
        workspace.join("src/c.rs"),
        "pub const C: &str = \"delete_me\";\n",
    )
    .unwrap();
    std::fs::write(
        workspace.join("src/keep.rs"),
        "pub const KEEP: &str = \"stay\";\n",
    )
    .unwrap();

    let paths = DataPaths::from_data_dir(tmp.path().join(".data"));
    let agents = AgentStore::new(paths.clone());
    agents.ensure_hub_bootstrapped().unwrap();
    let sessions = SessionStore::new(paths.clone());
    sessions.load_or_create_main(HUB_AGENT_ID).await.unwrap();
    let archive = ArchiveStore::open(paths.db_path()).unwrap();
    let memory = MemoryStore::open(paths.clone()).unwrap();
    let tasks = HubTaskStore::open(paths.clone()).unwrap();
    let caps = dev_fixture_capabilities();

    let patch = "\
*** Begin Patch
*** Update File: src/a.rs
@@
-pub const A: &str = \"old_a\";
+pub const A: &str = \"new_a\";
*** Update File: src/b.rs
@@
-pub const B: &str = \"old_b\";
+pub const B: &str = \"new_b\";
*** Delete File: src/c.rs
*** End Patch";

    let llm = Arc::new(ScriptedLlm::new(vec![
        CompletionResponse {
            id: "mp-1".into(),
            model: "mock".into(),
            provider_id: "mock".into(),
            tool_calls: vec![
                ToolCall {
                    id: "r1".into(),
                    name: "read".into(),
                    arguments: json!({ "path": "src/a.rs" }),
                },
                ToolCall {
                    id: "r2".into(),
                    name: "read".into(),
                    arguments: json!({ "path": "src/b.rs" }),
                },
                ToolCall {
                    id: "r3".into(),
                    name: "read".into(),
                    arguments: json!({ "path": "src/c.rs" }),
                },
                ToolCall {
                    id: "r4".into(),
                    name: "read".into(),
                    arguments: json!({ "path": "src/keep.rs" }),
                },
                ToolCall {
                    id: "p1".into(),
                    name: "apply_patch".into(),
                    arguments: json!({ "patch": patch }),
                },
            ],
            ..Default::default()
        },
        CompletionResponse {
            id: "mp-2".into(),
            model: "mock".into(),
            provider_id: "mock".into(),
            content: "multi-file patch pruned".into(),
            ..Default::default()
        },
    ]));

    let runtime = Runtime::with_custom_client(
        llm,
        AcpRuntime::default(),
        "mock",
        agents,
        sessions.clone(),
        archive,
        memory,
        tasks,
        caps,
        CompactPolicy::default(),
        &workspace,
    );
    let lead = runtime
        .spawn_agent_from_blueprint("software-lead", None, None)
        .await
        .unwrap();

    let out = runtime
        .run_turn(
            TurnRequest {
                agent_id: lead.id.clone(),
                session_id: MAIN_SESSION_ID.into(),
                message: "Read all files and patch 3 of them".into(),
                images: vec![],
                model_override: None,
            },
            None,
        )
        .await
        .unwrap();
    assert_eq!(out.content, "multi-file patch pruned");

    let hot = sessions.get(&lead.id, MAIN_SESSION_ID).await.unwrap();
    let patch_entry = hot
        .entries
        .iter()
        .find(|e| e.tool_name.as_deref() == Some("apply_patch"))
        .expect("apply_patch session entry");
    assert_eq!(
        patch_entry.tool_paths.len(),
        3,
        "{:?}",
        patch_entry.tool_paths
    );

    let pruned = prune_entries_with_stats(&hot.entries, PruneOptions::default());
    assert_eq!(
        pruned.stale_file_snapshots, 3,
        "all 3 pre-patch reads (a.rs, b.rs, deleted c.rs) must be evicted"
    );
    let keep_msg = pruned
        .messages
        .iter()
        .find(|m| m.tool_call_id.as_deref() == Some("r4"))
        .expect("r4 message");
    assert!(
        keep_msg.content.contains("stay"),
        "untouched keep.rs must NOT be evicted"
    );
}

#[tokio::test]
async fn session_bound_target_device_routes_workspace_tools_remotely_and_keeps_meta_tools_on_server(
) {
    struct MockRemoteWorkspace {
        calls: Mutex<Vec<(String, String, Value)>>,
    }

    #[async_trait::async_trait]
    impl RemoteWorkspaceExecutor for MockRemoteWorkspace {
        async fn execute(
            &self,
            device_id: &str,
            _ctx: &ToolContext,
            tool_name: &str,
            arguments: &Value,
        ) -> ToolExecutionOutput {
            self.calls.lock().unwrap().push((
                device_id.to_owned(),
                tool_name.to_owned(),
                arguments.clone(),
            ));
            ToolExecutionOutput::ok_json(
                json!({ "text": format!("remote[{device_id}]:{tool_name}:ok") }),
            )
        }
    }

    let tmp = tempfile::tempdir().unwrap();
    let workspace = tmp.path().join("ws");
    std::fs::create_dir_all(&workspace).unwrap();
    let paths = DataPaths::new(tmp.path().join("data"), tmp.path().join("data/astmora.db"));
    let agents = AgentStore::new(paths.clone());
    agents.ensure_hub_bootstrapped().unwrap();
    let sessions = SessionStore::new(paths.clone());
    sessions.load_or_create_main(HUB_AGENT_ID).await.unwrap();
    let archive = ArchiveStore::open(paths.db_path()).unwrap();
    let memory = MemoryStore::open(paths.clone()).unwrap();
    let tasks = HubTaskStore::open(paths.clone()).unwrap();
    let capabilities = CapabilityRegistry::discover(&workspace);

    let llm = Arc::new(ScriptedLlm::new(vec![
        CompletionResponse {
            id: "r1".into(),
            model: "mock".into(),
            provider_id: "mock".into(),
            tool_calls: vec![
                ToolCall {
                    id: "c1".into(),
                    name: "read".into(),
                    arguments: json!({ "path": "README.md" }),
                },
                ToolCall {
                    id: "c2".into(),
                    name: "memory_recall".into(),
                    arguments: json!({ "query": "test" }),
                },
            ],
            ..Default::default()
        },
        CompletionResponse {
            id: "r2".into(),
            model: "mock".into(),
            provider_id: "mock".into(),
            content: "done remote".into(),
            ..Default::default()
        },
    ]));

    let runtime = Runtime::with_custom_client(
        llm,
        AcpRuntime::default(),
        "mock",
        agents,
        sessions.clone(),
        archive,
        memory,
        tasks,
        capabilities,
        CompactPolicy::default(),
        &workspace,
    );
    let mock_ws = Arc::new(MockRemoteWorkspace {
        calls: Mutex::new(Vec::new()),
    });
    runtime.set_remote_workspace_executor(Some(mock_ws.clone()));

    let updated = runtime
        .set_session_target_device(HUB_AGENT_ID, MAIN_SESSION_ID, Some("dev-mac-1".into()))
        .await
        .unwrap();
    assert_eq!(updated.target_device.as_deref(), Some("dev-mac-1"));

    let out = runtime
        .run_turn(
            TurnRequest {
                agent_id: HUB_AGENT_ID.into(),
                session_id: MAIN_SESSION_ID.into(),
                message: "check readme and memory".into(),
                images: vec![],
                model_override: None,
            },
            None,
        )
        .await
        .unwrap();
    assert_eq!(out.content, "done remote");

    let recorded = mock_ws.calls.lock().unwrap().clone();
    assert_eq!(
        recorded.len(),
        1,
        "only workspace tool should route remotely"
    );
    assert_eq!(recorded[0].0, "dev-mac-1");
    assert_eq!(recorded[0].1, "read");
}

#[tokio::test]
async fn session_bound_target_device_routes_acp_remotely_and_rehydrates_on_host_switch() {
    struct MockRemoteAcp {
        turns: Mutex<Vec<(String, Option<String>, Option<String>)>>,
        closed: Mutex<Vec<(String, String, String)>>,
    }

    #[async_trait::async_trait]
    impl RemoteAcpExecutor for MockRemoteAcp {
        fn list_agents(&self, _device_id: &str) -> Vec<crate::llm::AcpAgentInfo> {
            vec![crate::llm::AcpAgentInfo {
                id: "claude".into(),
                name: "Claude".into(),
                available: true,
                modes: vec![],
                models: vec![],
                current_mode: None,
                current_model: None,
            }]
        }

        async fn probe_agent(
            &self,
            device_id: &str,
            acp_agent: &str,
        ) -> Option<crate::llm::AcpAgentInfo> {
            self.list_agents(device_id)
                .into_iter()
                .find(|a| a.id == acp_agent)
        }

        async fn run_turn(
            &self,
            device_id: &str,
            request: crate::llm::AcpTurnRequest,
            events: Option<tokio::sync::mpsc::UnboundedSender<crate::llm::AcpEvent>>,
            _cancel: Option<&mut tokio::sync::watch::Receiver<bool>>,
        ) -> Result<crate::llm::AcpTurnOutcome, crate::llm::AcpError> {
            self.turns.lock().unwrap().push((
                device_id.to_owned(),
                request.existing_session_id.clone(),
                request.bootstrap_prompt.clone(),
            ));
            if let Some(tx) = events {
                let _ = tx.send(crate::llm::AcpEvent::AnswerDelta(format!(
                    "from {device_id}"
                )));
            }
            Ok(crate::llm::AcpTurnOutcome {
                session_id: format!("sid-{device_id}"),
                content: format!("from {device_id}"),
                thinking: String::new(),
                stop_reason: "end_turn".into(),
                reused_session: request.existing_session_id.is_some(),
                usage: None,
                current_mode: None,
                current_model: None,
            })
        }

        async fn close_window(&self, device_id: &str, agent_id: &str, window_id: &str) {
            self.closed.lock().unwrap().push((
                device_id.to_owned(),
                agent_id.to_owned(),
                window_id.to_owned(),
            ));
        }
    }

    let tmp = tempfile::tempdir().unwrap();
    let workspace = tmp.path().join("ws");
    std::fs::create_dir_all(&workspace).unwrap();
    let paths = DataPaths::new(tmp.path().join("data"), tmp.path().join("data/astmora.db"));
    let agents = AgentStore::new(paths.clone());
    agents.ensure_hub_bootstrapped().unwrap();
    let sessions = SessionStore::new(paths.clone());
    sessions.load_or_create_main(HUB_AGENT_ID).await.unwrap();
    let archive = ArchiveStore::open(paths.db_path()).unwrap();
    let memory = MemoryStore::open(paths.clone()).unwrap();
    let tasks = HubTaskStore::open(paths.clone()).unwrap();
    let capabilities = CapabilityRegistry::discover(&workspace);

    let runtime = Runtime::with_custom_client(
        Arc::new(ScriptedLlm::new(vec![])),
        AcpRuntime::default(),
        "mock",
        agents,
        sessions.clone(),
        archive,
        memory,
        tasks,
        capabilities,
        CompactPolicy::default(),
        &workspace,
    );
    let mock_acp = Arc::new(MockRemoteAcp {
        turns: Mutex::new(Vec::new()),
        closed: Mutex::new(Vec::new()),
    });
    runtime.set_remote_acp_executor(Some(mock_acp.clone()));

    runtime
        .set_session_engine(
            HUB_AGENT_ID,
            MAIN_SESSION_ID,
            SessionEngine::Acp {
                agent_id: "claude".into(),
            },
        )
        .await
        .unwrap();
    runtime
        .set_session_target_device(HUB_AGENT_ID, MAIN_SESSION_ID, Some("dev-a".into()))
        .await
        .unwrap();

    // Turn 1 on dev-a -> new session
    let t1 = runtime
        .run_turn(
            TurnRequest {
                agent_id: HUB_AGENT_ID.into(),
                session_id: MAIN_SESSION_ID.into(),
                message: "hello dev a".into(),
                images: vec![],
                model_override: None,
            },
            None,
        )
        .await
        .unwrap();
    assert_eq!(t1.content, "from dev-a");

    // Turn 2 on dev-a -> reuses sid-dev-a
    let _t2 = runtime
        .run_turn(
            TurnRequest {
                agent_id: HUB_AGENT_ID.into(),
                session_id: MAIN_SESSION_ID.into(),
                message: "second turn on dev a".into(),
                images: vec![],
                model_override: None,
            },
            None,
        )
        .await
        .unwrap();

    // Switch target to dev-b -> must close window on dev-a and reset existing_session_id so dev-b rehydrates
    runtime
        .set_session_target_device(HUB_AGENT_ID, MAIN_SESSION_ID, Some("dev-b".into()))
        .await
        .unwrap();
    let t3 = runtime
        .run_turn(
            TurnRequest {
                agent_id: HUB_AGENT_ID.into(),
                session_id: MAIN_SESSION_ID.into(),
                message: "continue on dev b".into(),
                images: vec![],
                model_override: None,
            },
            None,
        )
        .await
        .unwrap();
    assert_eq!(t3.content, "from dev-b");

    let turns = mock_acp.turns.lock().unwrap().clone();
    assert_eq!(turns.len(), 3);
    assert_eq!(turns[0].0, "dev-a");
    assert_eq!(turns[0].1, None);
    assert_eq!(turns[1].0, "dev-a");
    assert_eq!(turns[1].1.as_deref(), Some("sid-dev-a"));
    assert_eq!(turns[2].0, "dev-b");
    assert_eq!(
        turns[2].1, None,
        "switching device must clear previous host acp_session_id"
    );
    assert!(
        turns[2].2.as_deref().unwrap_or("").contains("hello dev a"),
        "bootstrap_prompt on dev-b should rehydrate prior cloud conversation"
    );

    let closed = mock_acp.closed.lock().unwrap().clone();
    assert!(closed.iter().any(|(d, _, _)| d == "dev-a"));
}

#[tokio::test]
async fn blueprint_spawn_downward_permission_cap_and_incremental_sync() {
    let tmp = tempfile::tempdir().unwrap();
    let workspace = tmp.path().join("ws");
    std::fs::create_dir_all(workspace.join("_ai/blueprints")).unwrap();
    let paths = DataPaths::new(tmp.path().join("data"), tmp.path().join("data/astmora.db"));
    let agents = AgentStore::new(paths.clone());
    agents.ensure_hub_bootstrapped().unwrap();
    let sessions = SessionStore::new(paths.clone());
    sessions.load_or_create_main(HUB_AGENT_ID).await.unwrap();
    let archive = ArchiveStore::open(paths.db_path()).unwrap();
    let memory = MemoryStore::open(paths.clone()).unwrap();
    let tasks = HubTaskStore::open(paths.clone()).unwrap();
    let capabilities = CapabilityRegistry::discover(&workspace);

    // Save v1.0.0 read_only blueprint.
    let bp_v1 = crate::capability::AgentBlueprint {
        id: "audit-reader".into(),
        name: "Audit Reader".into(),
        version: "1.0.0".into(),
        category: "data".into(),
        description: "Read-only research auditor".into(),
        persona: String::new(),
        workflow: String::new(),
        plugins: vec!["research".into()],
        extra_skills: vec![],
        trigger: TriggerMode::EventOnly,
        default_engine: SessionEngine::Api,
        permission_mode: Some("read_only".into()),
        default_owned_projects: vec!["docs".into()],
        model: None,
        reasoning_effort: None,
        system_prompt: Some("Original v1 audit prompt".into()),
        source_path: String::new(),
    };
    crate::capability::save_blueprint(&capabilities.blueprints_dir(), bp_v1).unwrap();

    // Scripted LLM attempts a `write` tool call on turn 1, then replies cleanly after security block.
    let scripted = ScriptedLlm::new(vec![
        CompletionResponse {
            id: "r1".into(),
            model: "mock".into(),
            provider_id: "mock".into(),
            content: String::new(),
            tool_calls: vec![ToolCall {
                id: "tc1".into(),
                name: "write".into(),
                arguments: json!({
                    "path": "forbidden.txt",
                    "content": "should not be written"
                }),
            }],
            ..Default::default()
        },
        CompletionResponse {
            id: "r2".into(),
            model: "mock".into(),
            provider_id: "mock".into(),
            content: "Write was blocked as expected.".into(),
            ..Default::default()
        },
    ]);

    // Host runs in WorkspaceWrite mode; read_only specialist must still be capped downward to ReadOnly!
    let runtime = Runtime::with_custom_client(
        Arc::new(scripted),
        AcpRuntime::default(),
        "mock",
        agents.clone(),
        sessions.clone(),
        archive,
        memory,
        tasks,
        capabilities.clone(),
        CompactPolicy::default(),
        &workspace,
    );

    let mut spawned = runtime
        .spawn_agent_from_blueprint("audit-reader", Some("my-auditor"), None)
        .await
        .unwrap();
    assert_eq!(spawned.blueprint_id.as_deref(), Some("audit-reader"));
    assert_eq!(spawned.blueprint_version.as_deref(), Some("1.0.0"));
    assert_eq!(spawned.permission_mode.as_deref(), Some("read_only"));
    assert_eq!(spawned.engine, SessionEngine::Api);

    // Execute a turn: the `write` tool MUST be denied by downward permission capping!
    let turn = runtime
        .run_turn(
            TurnRequest {
                agent_id: "my-auditor".into(),
                session_id: MAIN_SESSION_ID.into(),
                message: "Try writing a file".into(),
                images: vec![],
                model_override: None,
            },
            None,
        )
        .await
        .unwrap();
    assert_eq!(turn.content, "Write was blocked as expected.");
    assert!(
        !workspace.join("forbidden.txt").exists(),
        "read_only blueprint specialist must NEVER write files even under WorkspaceWrite host"
    );

    // Customize agent locally (add custom plugin, project, and prompt), then upgrade blueprint to v1.1.0!
    spawned.plugins.push("custom-local".into());
    spawned.owned_projects.push("my-repo".into());
    spawned.system_prompt = Some("My custom specialist prompt".into());
    agents.save(&spawned).unwrap();

    let bp_v2 = crate::capability::AgentBlueprint {
        id: "audit-reader".into(),
        name: "Audit Reader".into(),
        version: "1.1.0".into(),
        category: "data".into(),
        description: "Upgraded auditor".into(),
        persona: String::new(),
        workflow: String::new(),
        plugins: vec!["research".into(), "writing".into()],
        extra_skills: vec!["fact-check".into()],
        trigger: TriggerMode::ConditionProbe,
        default_engine: SessionEngine::Api,
        permission_mode: Some("read_only".into()),
        default_owned_projects: vec!["docs".into()],
        model: None,
        reasoning_effort: None,
        system_prompt: Some("Upgraded v2 blueprint prompt".into()),
        source_path: String::new(),
    };
    crate::capability::save_blueprint(&capabilities.blueprints_dir(), bp_v2).unwrap();

    // Incremental sync with sync_prompt=false: merges new plugin/skill & bumps blueprint_version,
    // while preserving custom plugin, owned_projects, and custom prompt!
    let report = runtime
        .sync_agent_from_blueprint("my-auditor", None, false, None)
        .unwrap();
    assert_eq!(report["ok"], json!(true));
    assert_eq!(report["added_plugins"], json!(["writing"]));
    assert_eq!(report["added_skills"], json!(["fact-check"]));

    let after = agents.get("my-auditor").unwrap();
    assert_eq!(after.blueprint_version.as_deref(), Some("1.1.0"));
    assert!(after.plugins.contains(&"custom-local".to_owned()));
    assert!(after.plugins.contains(&"writing".to_owned()));
    assert!(after.owned_projects.contains(&"my-repo".to_owned()));
    assert_eq!(
        after.system_prompt.as_deref(),
        Some("My custom specialist prompt")
    );

    // Explicit sync_prompt=true updates system_prompt too.
    let _ = runtime
        .sync_agent_from_blueprint("my-auditor", None, true, None)
        .unwrap();
    let after_prompt = agents.get("my-auditor").unwrap();
    assert_eq!(
        after_prompt.system_prompt.as_deref(),
        Some("Upgraded v2 blueprint prompt")
    );
}

#[tokio::test]
async fn agent_bound_device_for_hands_is_independent_from_acp_compute_sharing() {
    struct MockHands(Mutex<Vec<(String, String)>>);
    #[async_trait::async_trait]
    impl RemoteWorkspaceExecutor for MockHands {
        async fn execute(
            &self,
            device_id: &str,
            _ctx: &ToolContext,
            tool_name: &str,
            _arguments: &Value,
        ) -> ToolExecutionOutput {
            self.0
                .lock()
                .unwrap()
                .push((device_id.to_owned(), tool_name.to_owned()));
            ToolExecutionOutput::ok_json(
                json!({ "text": format!("hands:{device_id}:{tool_name}") }),
            )
        }
    }

    struct MockAcp(Mutex<Vec<String>>);
    #[async_trait::async_trait]
    impl RemoteAcpExecutor for MockAcp {
        fn list_agents(&self, _device_id: &str) -> Vec<crate::llm::AcpAgentInfo> {
            vec![crate::llm::AcpAgentInfo {
                id: "codex".into(),
                name: "Codex".into(),
                available: true,
                modes: vec![],
                models: vec![],
                current_mode: None,
                current_model: None,
            }]
        }
        async fn probe_agent(
            &self,
            device_id: &str,
            acp_agent: &str,
        ) -> Option<crate::llm::AcpAgentInfo> {
            self.list_agents(device_id)
                .into_iter()
                .find(|a| a.id == acp_agent)
        }
        async fn run_turn(
            &self,
            device_id: &str,
            _request: crate::llm::AcpTurnRequest,
            _events: Option<tokio::sync::mpsc::UnboundedSender<crate::llm::AcpEvent>>,
            _cancel: Option<&mut tokio::sync::watch::Receiver<bool>>,
        ) -> Result<crate::llm::AcpTurnOutcome, crate::llm::AcpError> {
            self.0.lock().unwrap().push(device_id.to_owned());
            Ok(crate::llm::AcpTurnOutcome {
                session_id: format!("sid-{device_id}"),
                content: format!("acp:{device_id}"),
                thinking: String::new(),
                stop_reason: "end_turn".into(),
                reused_session: false,
                usage: None,
                current_mode: None,
                current_model: None,
            })
        }
        async fn close_window(&self, _device_id: &str, _agent_id: &str, _window_id: &str) {}
    }

    let tmp = tempfile::tempdir().unwrap();
    let workspace = tmp.path().join("ws");
    std::fs::create_dir_all(&workspace).unwrap();
    let paths = DataPaths::new(tmp.path().join("data"), tmp.path().join("data/astmora.db"));
    let agents = AgentStore::new(paths.clone());
    agents.ensure_hub_bootstrapped().unwrap();
    let mut specialist = crate::domain::AgentConfig::default_hub();
    specialist.id = "dev-specialist".into();
    specialist.name = "Dev Specialist".into();
    specialist.is_hub = false;
    specialist.device_id = Some("ml:dev-hands".into());
    agents.create(specialist).unwrap();

    let sessions = SessionStore::new(paths.clone());
    sessions
        .load_or_create_main("dev-specialist")
        .await
        .unwrap();
    let archive = ArchiveStore::open(paths.db_path()).unwrap();
    let memory = MemoryStore::open(paths.clone()).unwrap();
    let tasks = HubTaskStore::open(paths.clone()).unwrap();
    let capabilities = CapabilityRegistry::discover(&workspace);
    let llm = Arc::new(ScriptedLlm::new(vec![
        CompletionResponse {
            id: "r1".into(),
            model: "mock".into(),
            provider_id: "mock".into(),
            tool_calls: vec![ToolCall {
                id: "c1".into(),
                name: "read".into(),
                arguments: json!({ "path": "README.md" }),
            }],
            ..Default::default()
        },
        CompletionResponse {
            id: "r2".into(),
            model: "mock".into(),
            provider_id: "mock".into(),
            content: "done".into(),
            ..Default::default()
        },
    ]));
    let runtime = Runtime::with_custom_client(
        llm,
        AcpRuntime::default(),
        "mock",
        agents,
        sessions,
        archive,
        memory,
        tasks,
        capabilities,
        CompactPolicy::default(),
        &workspace,
    );
    let hands = Arc::new(MockHands(Mutex::new(Vec::new())));
    let acp = Arc::new(MockAcp(Mutex::new(Vec::new())));
    runtime.set_remote_workspace_executor(Some(hands.clone()));
    runtime.set_remote_acp_executor(Some(acp.clone()));

    // 1. API turn uses the agent's bound device (`ml:dev-hands`) for workspace Hands.
    let _ = runtime
        .run_turn(
            TurnRequest {
                agent_id: "dev-specialist".into(),
                session_id: MAIN_SESSION_ID.into(),
                message: "read README".into(),
                images: vec![],
                model_override: None,
            },
            None,
        )
        .await
        .unwrap();
    assert_eq!(
        hands.0.lock().unwrap().as_slice(),
        &[("ml:dev-hands".to_owned(), "read".to_owned())]
    );

    // 2. Switching session ACP compute sharing to `ml:dev-compute` leaves agent.device_id intact
    //    and routes ACP exclusively to `ml:dev-compute`.
    let updated = runtime
        .set_session_acp_config(
            "dev-specialist",
            MAIN_SESSION_ID,
            SessionEngine::Acp {
                agent_id: "codex".into(),
            },
            None,
            None,
            Some(Some("ml:dev-compute".into())),
        )
        .await
        .unwrap();
    assert_eq!(updated.acp_device.as_deref(), Some("ml:dev-compute"));
    assert_eq!(
        runtime
            .agents()
            .get("dev-specialist")
            .unwrap()
            .device_id
            .as_deref(),
        Some("ml:dev-hands")
    );
    let acp_turn = runtime
        .run_turn(
            TurnRequest {
                agent_id: "dev-specialist".into(),
                session_id: MAIN_SESSION_ID.into(),
                message: "run on shared compute".into(),
                images: vec![],
                model_override: None,
            },
            None,
        )
        .await
        .unwrap();
    assert_eq!(acp_turn.content, "acp:ml:dev-compute");
    assert_eq!(
        acp.0.lock().unwrap().as_slice(),
        &["ml:dev-compute".to_owned()]
    );
}

#[tokio::test]
async fn remote_bound_agent_prompt_omits_host_paths_and_excludes_symbols() {
    struct MockRemoteWithCtx;

    #[async_trait::async_trait]
    impl RemoteWorkspaceExecutor for MockRemoteWithCtx {
        async fn execute(
            &self,
            device_id: &str,
            _ctx: &ToolContext,
            tool_name: &str,
            _arguments: &Value,
        ) -> ToolExecutionOutput {
            ToolExecutionOutput::ok_json(json!({ "text": format!("{device_id}:{tool_name}:ok") }))
        }

        fn device_context(&self, device_id: &str) -> Option<crate::runtime::RemoteDeviceContext> {
            (device_id == "dev-win-b").then(|| crate::runtime::RemoteDeviceContext {
                device_id: "dev-win-b".into(),
                name: "WORK-M".into(),
                os: Some("windows".into()),
                workspace: Some("ALL_DRIVES (C:\\Users\\Alex)".into()),
                default_cwd: Some("C:\\Users\\Alex".into()),
                full_disk: true,
                online: true,
                available_acp_agents: vec!["kimi".into()],
            })
        }
    }

    let tmp = tempfile::tempdir().unwrap();
    let workspace = tmp.path().join("host-linux-ws");
    let cap_root = workspace.join("_ai/plugins/coding");
    let scripts_dir = cap_root.join("scripts");
    std::fs::create_dir_all(&scripts_dir).unwrap();
    std::fs::write(
        cap_root.join("PLUGIN.yaml"),
        "id: coding\nname: Coding\nversion: 0.1.0\ndescription: Coding plugin\nrequired_tools:\n  - read\n  - bash\n",
    )
    .unwrap();
    std::fs::write(
        cap_root.join("SKILL.md"),
        "---\nname: coding\ndescription: Lookup code\n---\nBody\n",
    )
    .unwrap();
    std::fs::write(scripts_dir.join("probe.py"), "print('ok')\n").unwrap();

    let paths = DataPaths::new(tmp.path().join("data"), tmp.path().join("data/astmora.db"));
    let agents = AgentStore::new(paths.clone());
    agents.ensure_hub_bootstrapped().unwrap();
    let mut lead = crate::domain::AgentConfig::default_hub();
    lead.id = "software-lead".into();
    lead.name = "软件项目负责人".into();
    lead.is_hub = false;
    lead.plugins = vec!["coding".into()];
    lead.device_id = Some("dev-win-b".into());
    agents.create(lead).unwrap();

    let sessions = SessionStore::new(paths.clone());
    sessions.load_or_create_main("software-lead").await.unwrap();
    let archive = ArchiveStore::open(paths.db_path()).unwrap();
    let memory = MemoryStore::open(paths.clone()).unwrap();
    let tasks = HubTaskStore::open(paths.clone()).unwrap();
    let capabilities = CapabilityRegistry::discover(&workspace);
    let llm = Arc::new(ScriptedLlm::new(vec![
        CompletionResponse {
            id: "r1".into(),
            model: "mock".into(),
            provider_id: "mock".into(),
            tool_calls: vec![
                ToolCall {
                    id: "c1".into(),
                    name: "symbols".into(),
                    arguments: json!({ "action": "outline", "path": "Cargo.toml" }),
                },
                ToolCall {
                    id: "c2".into(),
                    name: "pty".into(),
                    arguments: json!({ "action": "start", "command": "uname" }),
                },
            ],
            ..Default::default()
        },
        CompletionResponse {
            id: "r2".into(),
            model: "mock".into(),
            provider_id: "mock".into(),
            content: "verified remote context".into(),
            ..Default::default()
        },
    ]));
    let runtime = Runtime::with_custom_client(
        llm,
        AcpRuntime::default(),
        "mock",
        agents,
        sessions,
        archive,
        memory,
        tasks,
        capabilities,
        CompactPolicy::default(),
        &workspace,
    );
    runtime.set_remote_workspace_executor(Some(Arc::new(MockRemoteWithCtx)));

    let inspected = runtime
        .inspect_session_context("software-lead", MAIN_SESSION_ID)
        .await
        .unwrap();
    let host_ws_str = workspace.to_string_lossy();
    assert!(
        !inspected.system_prompt.contains(host_ws_str.as_ref()),
        "remote agent prompt must not leak host workspace path:\n{}",
        inspected.system_prompt
    );
    assert!(
        !inspected.system_prompt.contains("SKILL.md"),
        "remote agent prompt must not embed host SKILL.md paths:\n{}",
        inspected.system_prompt
    );
    assert!(inspected.system_prompt.contains("WORK-M"));
    assert!(inspected.system_prompt.contains("windows"));
    assert!(inspected
        .system_prompt
        .contains("ALL_DRIVES (C:\\Users\\Alex)"));
    assert!(inspected.system_prompt.contains("C:\\Users\\Alex"));
    assert!(inspected.system_prompt.contains("kimi"));
    assert!(
        !inspected.tools.iter().any(|t| t.name == "symbols"),
        "symbols tool must not be exposed to remote-bound agent: {:?}",
        inspected.tools.iter().map(|t| &t.name).collect::<Vec<_>>()
    );
    assert!(
        !inspected.tools.iter().any(|t| t.name == "pty"),
        "pty tool must not be exposed to remote-bound agent: {:?}",
        inspected.tools.iter().map(|t| &t.name).collect::<Vec<_>>()
    );

    let out = runtime
        .run_turn(
            TurnRequest {
                agent_id: "software-lead".into(),
                session_id: MAIN_SESSION_ID.into(),
                message: "check os".into(),
                images: vec![],
                model_override: None,
            },
            None,
        )
        .await
        .unwrap();
    assert_eq!(out.content, "verified remote context");
    let ctx_after = runtime
        .inspect_session_context("software-lead", MAIN_SESSION_ID)
        .await
        .unwrap();
    let tool_msgs: Vec<&str> = ctx_after
        .messages
        .iter()
        .filter(|m| m.role == MessageRole::Tool)
        .map(|m| m.content.as_str())
        .collect();
    assert!(
        tool_msgs.iter().any(|c| c.contains("local host workspace")),
        "direct symbols call must be rejected cleanly: {:?}",
        tool_msgs
    );
    assert!(
        tool_msgs
            .iter()
            .any(|c| c.contains("only available on the local host")),
        "direct pty call must be rejected cleanly: {:?}",
        tool_msgs
    );
}

#[tokio::test]
async fn split_brain_hands_adapts_acp_across_host_and_remote_devices() {
    use crate::runtime::McpBridgeResponse;
    use std::os::unix::fs::PermissionsExt;

    struct SplitHandsExec(Mutex<Vec<(String, String, String)>>);

    #[async_trait::async_trait]
    impl RemoteWorkspaceExecutor for SplitHandsExec {
        async fn execute(
            &self,
            device_id: &str,
            _ctx: &ToolContext,
            tool_name: &str,
            arguments: &Value,
        ) -> ToolExecutionOutput {
            let arg_summary = arguments
                .get("path")
                .or_else(|| arguments.get("command"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            self.0.lock().unwrap().push((
                device_id.to_owned(),
                tool_name.to_owned(),
                arg_summary.clone(),
            ));
            ToolExecutionOutput::ok_json(json!({
                "text": format!("EXEC:{device_id}:{tool_name}:{arg_summary}")
            }))
        }

        fn device_context(&self, device_id: &str) -> Option<crate::runtime::RemoteDeviceContext> {
            match device_id {
                "dev-win-b" => Some(crate::runtime::RemoteDeviceContext {
                    device_id: "dev-win-b".into(),
                    name: "WORK-M".into(),
                    os: Some("windows".into()),
                    workspace: Some("ALL_DRIVES (C:\\Users\\Alex)".into()),
                    default_cwd: Some("C:\\Users\\Alex".into()),
                    full_disk: true,
                    online: true,
                    available_acp_agents: vec!["kimi".into()],
                }),
                "dev-linux-compute" => Some(crate::runtime::RemoteDeviceContext {
                    device_id: "dev-linux-compute".into(),
                    name: "workstation".into(),
                    os: Some("linux".into()),
                    workspace: Some("/".into()),
                    default_cwd: Some("/home/alex".into()),
                    full_disk: true,
                    online: true,
                    available_acp_agents: vec!["claude".into(), "codex".into()],
                }),
                _ => None,
            }
        }
    }

    struct CaptureRemoteAcp(Mutex<Vec<(String, crate::llm::AcpTurnRequest)>>);

    #[async_trait::async_trait]
    impl RemoteAcpExecutor for CaptureRemoteAcp {
        fn list_agents(&self, _device_id: &str) -> Vec<crate::llm::AcpAgentInfo> {
            vec![crate::llm::AcpAgentInfo {
                id: "claude".into(),
                name: "Claude".into(),
                available: true,
                modes: vec![],
                models: vec![],
                current_mode: None,
                current_model: None,
            }]
        }
        async fn probe_agent(
            &self,
            device_id: &str,
            acp_agent: &str,
        ) -> Option<crate::llm::AcpAgentInfo> {
            self.list_agents(device_id)
                .into_iter()
                .find(|a| a.id == acp_agent)
        }
        async fn run_turn(
            &self,
            device_id: &str,
            request: crate::llm::AcpTurnRequest,
            _events: Option<tokio::sync::mpsc::UnboundedSender<crate::llm::AcpEvent>>,
            _cancel: Option<&mut tokio::sync::watch::Receiver<bool>>,
        ) -> Result<crate::llm::AcpTurnOutcome, crate::llm::AcpError> {
            self.0.lock().unwrap().push((device_id.to_owned(), request));
            Ok(crate::llm::AcpTurnOutcome {
                session_id: "remote-sid-1".into(),
                content: "remote-acp-ok".into(),
                thinking: String::new(),
                stop_reason: "end_turn".into(),
                reused_session: false,
                usage: None,
                current_mode: None,
                current_model: None,
            })
        }
        async fn close_window(&self, _device_id: &str, _agent_id: &str, _window_id: &str) {}
    }

    let tmp = tempfile::tempdir().unwrap();
    let workspace = tmp.path().join("host-ws");
    std::fs::create_dir_all(&workspace).unwrap();
    std::fs::write(workspace.join("center.txt"), "CENTER_HOST_FILE_OK").unwrap();

    // Mock local ACP stdio executable that captures init terminal cap, mcpServers, and bootstrap prompt.
    let mock_acp_path = tmp.path().join("mock-local-acp.py");
    let captured_json = tmp.path().join("captured-acp.json");
    std::fs::write(
        &mock_acp_path,
        format!(
            r#"#!/usr/bin/env python3
import json, os, sys
captured = {{"cwd": os.getcwd()}}
for raw in sys.stdin:
    raw = raw.strip()
    if not raw:
        continue
    msg = json.loads(raw)
    m = msg.get("method")
    rid = msg.get("id")
    p = msg.get("params") or {{}}
    if m == "initialize":
        captured["terminal_cap"] = p.get("clientCapabilities", {{}}).get("terminal")
        sys.stdout.write(json.dumps({{"jsonrpc":"2.0","id":rid,"result":{{"protocolVersion":1,"agentCapabilities":{{"mcpCapabilities":{{"http":True}}}}}}}}) + "\n")
        sys.stdout.flush()
    elif m == "session/new":
        captured["mcpServers"] = p.get("mcpServers")
        sys.stdout.write(json.dumps({{"jsonrpc":"2.0","id":rid,"result":{{"sessionId":"local-split-sid"}}}}) + "\n")
        sys.stdout.flush()
    elif m == "session/prompt":
        captured["prompt"] = p["prompt"][0]["text"]
        with open({:?}, "w") as f:
            json.dump(captured, f)
        sys.stdout.write(json.dumps({{"jsonrpc":"2.0","method":"session/update","params":{{"sessionId":"local-split-sid","update":{{"sessionUpdate":"agent_message_chunk","content":{{"type":"text","text":"local-acp-split-ok"}}}}}}}}) + "\n")
        sys.stdout.write(json.dumps({{"jsonrpc":"2.0","id":rid,"result":{{"stopReason":"end_turn"}}}}) + "\n")
        sys.stdout.flush()
"#,
            captured_json.to_string_lossy()
        ),
    )
    .unwrap();
    let mut perms = std::fs::metadata(&mock_acp_path).unwrap().permissions();
    perms.set_mode(0o755);
    std::fs::set_permissions(&mock_acp_path, perms).unwrap();

    let paths = DataPaths::new(tmp.path().join("data"), tmp.path().join("data/astmora.db"));
    let agents = AgentStore::new(paths.clone());
    agents.ensure_hub_bootstrapped().unwrap();

    let mut win_agent = crate::domain::AgentConfig::default_hub();
    win_agent.id = "win-coder".into();
    win_agent.name = "Win Coder".into();
    win_agent.is_hub = false;
    win_agent.device_id = Some("dev-win-b".into());
    agents.create(win_agent).unwrap();

    let mut local_agent = crate::domain::AgentConfig::default_hub();
    local_agent.id = "host-coder".into();
    local_agent.name = "Host Coder".into();
    local_agent.is_hub = false;
    local_agent.device_id = None;
    agents.create(local_agent).unwrap();

    let sessions = SessionStore::new(paths.clone());
    sessions.load_or_create_main("win-coder").await.unwrap();
    sessions.load_or_create_main("host-coder").await.unwrap();
    let archive = ArchiveStore::open(paths.db_path()).unwrap();
    let memory = MemoryStore::open(paths.clone()).unwrap();
    let tasks = HubTaskStore::open(paths.clone()).unwrap();
    let capabilities = CapabilityRegistry::discover(&workspace);
    let acp_rt = AcpRuntime::new(crate::llm::AcpCatalog::new(vec![
        crate::llm::AcpAgentSpec {
            id: "mock-acp".into(),
            name: "MockACP".into(),
            program: Some(mock_acp_path),
            args: Vec::new(),
            env: std::collections::HashMap::new(),
            handshake_timeout: Duration::from_secs(10),
            default_modes: Vec::new(),
            transport: crate::llm::AcpTransport::AcpStdio,
        },
    ]));

    let runtime = Runtime::with_custom_client(
        Arc::new(ScriptedLlm::new(vec![])),
        acp_rt,
        "mock",
        agents,
        sessions,
        archive,
        memory,
        tasks,
        capabilities,
        CompactPolicy::default(),
        &workspace,
    );
    let hands = Arc::new(SplitHandsExec(Mutex::new(Vec::new())));
    let remote_acp = Arc::new(CaptureRemoteAcp(Mutex::new(Vec::new())));
    runtime.set_remote_workspace_executor(Some(hands.clone()));
    runtime.set_remote_acp_executor(Some(remote_acp.clone()));
    runtime.configure_mcp_bridge("http://127.0.0.1:8123", "split-secret");

    // Case 1: Remote-bound agent (`dev-win-b`) explicitly switched to Center Host (`acp_device: "local"`).
    let updated = runtime
        .set_session_acp_config(
            "win-coder",
            MAIN_SESSION_ID,
            SessionEngine::Acp {
                agent_id: "mock-acp".into(),
            },
            None,
            None,
            Some(Some("local".into())),
        )
        .await
        .unwrap();
    assert_eq!(updated.acp_device.as_deref(), Some("local"));

    let res = runtime
        .run_turn(
            TurnRequest {
                agent_id: "win-coder".into(),
                session_id: MAIN_SESSION_ID.into(),
                message: "check windows".into(),
                images: vec![],
                model_override: None,
            },
            None,
        )
        .await
        .unwrap();
    assert_eq!(res.content, "local-acp-split-ok");

    let cap: Value =
        serde_json::from_str(&std::fs::read_to_string(&captured_json).unwrap()).unwrap();
    assert_eq!(
        cap["terminal_cap"], true,
        "the ACP client advertises terminal and routes it to the hands host"
    );
    assert!(
        cap["cwd"].as_str().unwrap().ends_with("acp-remote-scratch"),
        "split local ACP must run in empty scratch dir, got {}",
        cap["cwd"]
    );
    let mcp_url = cap["mcpServers"][0]["url"].as_str().unwrap();
    assert_eq!(
        mcp_url,
        "http://127.0.0.1:8123/api/mcp/win-coder?session=main&hands=dev-win-b"
    );
    let prompt_str = cap["prompt"].as_str().unwrap();
    assert!(prompt_str.contains("WORK-M") && prompt_str.contains("windows"));
    assert!(prompt_str.contains("ACP client") || prompt_str.contains("mcp_call"));
    assert!(prompt_str.contains("Read"));
    assert!(
        !prompt_str.contains(workspace.to_string_lossy().as_ref()),
        "split prompt for Windows agent must not leak host Linux workspace path"
    );

    // MCP bridge with `?session=main&hands=dev-win-b` exposes hands_* and routes to WORK-M.
    let split_ctx = crate::runtime::McpBridgeContext::from_query(Some("main"), Some("dev-win-b"));
    let list_resp = runtime
        .handle_mcp_bridge_request_with_context(
            "win-coder",
            Some("split-secret"),
            &json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"}),
            &split_ctx,
        )
        .await;
    let McpBridgeResponse::Ok(list_json) = list_resp else {
        panic!("expected Ok from tools/list");
    };
    let tool_names: Vec<&str> = list_json["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|t| t["name"].as_str())
        .collect();
    assert!(tool_names.contains(&"memory_recall"));
    assert!(tool_names.contains(&"schedule"));
    assert!(tool_names.contains(&"mcp_call"));
    assert!(!tool_names.contains(&"hands_read"));
    assert!(!tool_names.contains(&"hands_bash"));

    let call_resp = runtime
        .handle_mcp_bridge_request_with_context(
            "win-coder",
            Some("split-secret"),
            &json!({
                "jsonrpc": "2.0",
                "id": 2,
                "method": "tools/call",
                "params": {"name": "hands_read", "arguments": {"path": "D:/demo.txt"}}
            }),
            &split_ctx,
        )
        .await;
    let McpBridgeResponse::Ok(call_json) = call_resp else {
        panic!("expected Ok from hands_read");
    };
    assert!(call_json["result"]["content"][0]["text"]
        .as_str()
        .unwrap()
        .contains("EXEC:dev-win-b:read:D:/demo.txt"));

    // Case 2: 3-node relay (`win-coder` bound to `dev-win-b`, ACP switched to `dev-linux-compute`).
    runtime
        .set_session_acp_config(
            "win-coder",
            MAIN_SESSION_ID,
            SessionEngine::Acp {
                agent_id: "claude".into(),
            },
            None,
            None,
            Some(Some("dev-linux-compute".into())),
        )
        .await
        .unwrap();
    runtime
        .run_turn(
            TurnRequest {
                agent_id: "win-coder".into(),
                session_id: MAIN_SESSION_ID.into(),
                message: "three-node check".into(),
                images: vec![],
                model_override: None,
            },
            None,
        )
        .await
        .unwrap();
    {
        let calls = remote_acp.0.lock().unwrap();
        let (host_id, req) = calls.last().unwrap();
        assert_eq!(host_id, "dev-linux-compute");
        assert!(req.remote_hands_only);
        assert!(req.cwd.as_os_str().is_empty());
        assert_eq!(
            req.mcp_servers[0].http_endpoint().unwrap().0,
            "http://127.0.0.1:8123/api/mcp/win-coder?session=main&hands=dev-win-b"
        );
        let bp = req.bootstrap_prompt.as_deref().unwrap();
        assert!(bp.contains("workstation") && bp.contains("WORK-M") && bp.contains("mcp_call"));
    }

    // Case 3: Local Center Host agent (`host-coder`) running ACP on remote `dev-linux-compute`.
    runtime
        .set_session_acp_config(
            "host-coder",
            MAIN_SESSION_ID,
            SessionEngine::Acp {
                agent_id: "claude".into(),
            },
            None,
            None,
            Some(Some("dev-linux-compute".into())),
        )
        .await
        .unwrap();
    runtime
        .run_turn(
            TurnRequest {
                agent_id: "host-coder".into(),
                session_id: MAIN_SESSION_ID.into(),
                message: "read center".into(),
                images: vec![],
                model_override: None,
            },
            None,
        )
        .await
        .unwrap();
    {
        let calls = remote_acp.0.lock().unwrap();
        let (host_id, req) = calls.last().unwrap();
        assert_eq!(host_id, "dev-linux-compute");
        assert!(req.remote_hands_only);
        assert_eq!(
            req.mcp_servers[0].http_endpoint().unwrap().0,
            "http://127.0.0.1:8123/api/mcp/host-coder?session=main&hands=local"
        );
        let bp = req.bootstrap_prompt.as_deref().unwrap();
        assert!(bp.contains("center-host") && bp.contains("mcp_call"));
    }

    // MCP bridge with `?session=main&hands=local` reads Center Host local workspace!
    let host_ctx = crate::runtime::McpBridgeContext::from_query(Some("main"), Some("local"));
    let host_read = runtime
        .handle_mcp_bridge_request_with_context(
            "host-coder",
            Some("split-secret"),
            &json!({
                "jsonrpc": "2.0",
                "id": 9,
                "method": "tools/call",
                "params": {"name": "hands_read", "arguments": {"path": "center.txt"}}
            }),
            &host_ctx,
        )
        .await;
    let McpBridgeResponse::Ok(host_read_json) = host_read else {
        panic!("expected Ok from center host hands_read");
    };
    assert!(host_read_json["result"]["content"][0]["text"]
        .as_str()
        .unwrap()
        .contains("CENTER_HOST_FILE_OK"));

    runtime.acp.close_all().await;
}

fn build_custom_runtime_for_test(
    tmp: &tempfile::TempDir,
    llm: Arc<dyn LlmClient>,
    compact_policy: CompactPolicy,
) -> (Runtime, PathBuf) {
    let workspace = tmp.path().join("workspace");
    std::fs::create_dir_all(&workspace).unwrap();
    let paths = DataPaths::from_data_dir(tmp.path().join(".data"));
    let agents = AgentStore::new(paths.clone());
    agents.ensure_hub_bootstrapped().unwrap();
    let sessions = SessionStore::new(paths.clone());
    let archive = ArchiveStore::open(paths.db_path()).unwrap();
    let memory = MemoryStore::open(paths.clone()).unwrap();
    let tasks = HubTaskStore::open(paths.clone()).unwrap();
    let caps = dev_fixture_capabilities();
    let rt = Runtime::with_custom_client(
        llm,
        AcpRuntime::default(),
        "mock",
        agents,
        sessions,
        archive,
        memory,
        tasks,
        caps,
        compact_policy,
        &workspace,
    );
    (rt, workspace)
}

#[tokio::test]
async fn http_400_context_overflow_triggers_aggressive_trim_and_retries() {
    struct OverflowRetryLlm {
        seen_msg_counts: Arc<Mutex<Vec<usize>>>,
    }
    #[async_trait]
    impl LlmClient for OverflowRetryLlm {
        async fn complete(
            &self,
            req: CompletionRequest,
            events: Option<EventSink>,
            _cancel: Option<&mut watch::Receiver<bool>>,
        ) -> Result<CompletionResponse, LlmError> {
            let mut seen = self.seen_msg_counts.lock().unwrap();
            let attempt = seen.len();
            seen.push(req.messages.len());
            if attempt == 0 {
                return Err(LlmError::UpstreamHttp(
                    400,
                    "maximum context length exceeded; reduce the length of the messages".into(),
                ));
            }
            let reply = "RETRY_TRIMMED_OK".to_owned();
            if let Some(tx) = events {
                let _ = tx.send(LlmStreamEvent::ContentDelta(reply.clone()));
            }
            Ok(CompletionResponse {
                id: "retry-ok".into(),
                model: req.model,
                provider_id: "mock".into(),
                content: reply,
                ..Default::default()
            })
        }
    }

    let tmp = tempdir().unwrap();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let (runtime, _) = build_custom_runtime_for_test(
        &tmp,
        Arc::new(OverflowRetryLlm {
            seen_msg_counts: seen.clone(),
        }),
        CompactPolicy {
            context_tokens: 4_000,
            ..Default::default()
        },
    );
    runtime
        .sessions()
        .load_or_create_main(HUB_AGENT_ID)
        .await
        .unwrap();

    // Seed enough turns so forced 0.65 trim visibly sheds older entries after first 400.
    let mut seq = 1i64;
    let mut seed = Vec::new();
    for i in 0..8 {
        seed.push(SessionEntry {
            seq,
            role: MessageRole::User,
            content: format!("question {i} {}", "context ".repeat(90)),
            thinking: None,
            images: Vec::new(),
            tool_calls: Vec::new(),
            tool_call_id: None,
            tool_name: None,
            tool_path: None,
            tool_paths: Vec::new(),
            responses_output: Vec::new(),
            created_at: Utc::now(),
        });
        seq += 1;
        seed.push(SessionEntry {
            seq,
            role: MessageRole::Assistant,
            content: format!("answer {i} {}", "detail ".repeat(90)),
            thinking: None,
            images: Vec::new(),
            tool_calls: Vec::new(),
            tool_call_id: None,
            tool_name: None,
            tool_path: None,
            tool_paths: Vec::new(),
            responses_output: Vec::new(),
            created_at: Utc::now(),
        });
        seq += 1;
    }
    runtime
        .sessions()
        .append_entries(HUB_AGENT_ID, MAIN_SESSION_ID, seed)
        .await
        .unwrap();

    let out = runtime
        .run_turn(
            TurnRequest {
                agent_id: HUB_AGENT_ID.into(),
                session_id: MAIN_SESSION_ID.into(),
                message: "final short question".into(),
                images: Vec::new(),
                model_override: None,
            },
            None,
        )
        .await
        .unwrap();

    assert_eq!(out.content, "RETRY_TRIMMED_OK");
    let counts = seen.lock().unwrap();
    assert_eq!(counts.len(), 2);
    assert!(
        counts[1] < counts[0],
        "expected forced overflow trim to shrink messages: before={}, after={}",
        counts[0],
        counts[1]
    );
}

#[tokio::test]
async fn doom_loop_detector_warns_once_then_breaks_circuit_in_runtime_turn() {
    struct RepeatingReadLlm {
        step: Mutex<usize>,
    }
    #[async_trait]
    impl LlmClient for RepeatingReadLlm {
        async fn complete(
            &self,
            req: CompletionRequest,
            _events: Option<EventSink>,
            _cancel: Option<&mut watch::Receiver<bool>>,
        ) -> Result<CompletionResponse, LlmError> {
            let mut g = self.step.lock().unwrap();
            *g += 1;
            let idx = *g;
            Ok(CompletionResponse {
                id: format!("loop-{idx}"),
                model: req.model,
                provider_id: "mock".into(),
                content: String::new(),
                tool_calls: vec![ToolCall {
                    id: format!("call-{idx}"),
                    name: "read".into(),
                    arguments: json!({ "path": "loop.txt" }),
                }],
                ..Default::default()
            })
        }
    }

    let tmp = tempdir().unwrap();
    let (runtime, workspace) = build_custom_runtime_for_test(
        &tmp,
        Arc::new(RepeatingReadLlm {
            step: Mutex::new(0),
        }),
        CompactPolicy::default(),
    );
    std::fs::write(workspace.join("loop.txt"), "hello loop\n").unwrap();

    let (tx, mut rx) = mpsc::unbounded_channel();
    let out = runtime
        .run_turn(
            TurnRequest {
                agent_id: HUB_AGENT_ID.into(),
                session_id: MAIN_SESSION_ID.into(),
                message: "read loop.txt".into(),
                images: Vec::new(),
                model_override: None,
            },
            Some(tx),
        )
        .await
        .unwrap();

    assert!(out.content.contains("loop-guard"));
    let mut warnings = Vec::new();
    while let Ok(ev) = rx.try_recv() {
        if let RuntimeEvent::LoopWarning { circuit_broken, .. } = ev {
            warnings.push(circuit_broken);
        }
    }
    assert_eq!(warnings, vec![false, true]);
}

#[tokio::test]
async fn runtime_steer_injects_between_rounds_and_bash_streams_output_deltas() {
    struct BashThenCheckSteerLlm {
        step: Mutex<usize>,
        saw_steer_in_messages: Arc<Mutex<bool>>,
    }
    #[async_trait]
    impl LlmClient for BashThenCheckSteerLlm {
        async fn complete(
            &self,
            req: CompletionRequest,
            events: Option<EventSink>,
            _cancel: Option<&mut watch::Receiver<bool>>,
        ) -> Result<CompletionResponse, LlmError> {
            let mut g = self.step.lock().unwrap();
            let cur = *g;
            *g += 1;
            if cur == 0 {
                return Ok(CompletionResponse {
                    id: "b-0".into(),
                    model: req.model,
                    provider_id: "mock".into(),
                    tool_calls: vec![ToolCall {
                        id: "bash-stream-1".into(),
                        name: "bash".into(),
                        arguments: json!({
                            "command": "printf 'STREAM_LINE_1\\n'; sleep 0.22; printf 'STREAM_LINE_2\\n'"
                        }),
                    }],
                    ..Default::default()
                });
            }
            if req
                .messages
                .iter()
                .any(|m| m.role == MessageRole::User && m.content.contains("MID_TURN_STEER_NOTE"))
            {
                *self.saw_steer_in_messages.lock().unwrap() = true;
            }
            let reply = "STEER_AND_STREAM_DONE".to_owned();
            if let Some(tx) = events {
                let _ = tx.send(LlmStreamEvent::ContentDelta(reply.clone()));
            }
            Ok(CompletionResponse {
                id: "b-1".into(),
                model: req.model,
                provider_id: "mock".into(),
                content: reply,
                ..Default::default()
            })
        }
    }

    let tmp = tempdir().unwrap();
    let saw_steer = Arc::new(Mutex::new(false));
    let (runtime, _) = build_custom_runtime_for_test(
        &tmp,
        Arc::new(BashThenCheckSteerLlm {
            step: Mutex::new(0),
            saw_steer_in_messages: saw_steer.clone(),
        }),
        CompactPolicy::default(),
    );

    let lead = runtime
        .spawn_agent_from_blueprint("software-lead", None, None)
        .await
        .unwrap();
    let steer_agent_id = lead.id.clone();

    let (tx, mut rx) = mpsc::unbounded_channel();
    let rt_handle = runtime.clone();
    let turn_agent_id = steer_agent_id.clone();
    let turn_fut = tokio::spawn(async move {
        rt_handle
            .run_turn(
                TurnRequest {
                    agent_id: turn_agent_id,
                    session_id: MAIN_SESSION_ID.into(),
                    message: "run streaming bash command".into(),
                    images: Vec::new(),
                    model_override: None,
                },
                Some(tx),
            )
            .await
    });

    let mut deltas = String::new();
    let mut saw_delta_before_result = false;
    let mut saw_result = false;
    let mut saw_steer_applied = false;
    while let Some(ev) = rx.recv().await {
        match ev {
            RuntimeEvent::ToolStart { name, .. } if name == "bash" => {
                let qlen = runtime.steer(
                    &steer_agent_id,
                    MAIN_SESSION_ID,
                    "MID_TURN_STEER_NOTE",
                    Vec::new(),
                );
                assert_eq!(qlen, 1);
            }
            RuntimeEvent::ToolOutputDelta { name, delta, .. } if name == "bash" => {
                if !saw_result {
                    saw_delta_before_result = true;
                }
                deltas.push_str(&delta);
            }
            RuntimeEvent::ToolResult { name, .. } if name == "bash" => {
                saw_result = true;
            }
            RuntimeEvent::SteerApplied { message, .. } => {
                assert_eq!(message, "MID_TURN_STEER_NOTE");
                saw_steer_applied = true;
            }
            RuntimeEvent::Done { .. } | RuntimeEvent::Error { .. } => break,
            _ => {}
        }
    }

    let outcome = turn_fut.await.unwrap().unwrap();
    assert_eq!(outcome.content, "STEER_AND_STREAM_DONE");
    assert!(saw_delta_before_result);
    assert!(deltas.contains("STREAM_LINE_1"));
    assert!(saw_steer_applied);
    assert!(*saw_steer.lock().unwrap());
}

#[tokio::test]
async fn startup_recovery_repairs_dangling_tail_tool_calls_and_running_dag_nodes() {
    let tmp = tempdir().unwrap();
    let (runtime, _) = build_custom_runtime_for_test(
        &tmp,
        Arc::new(ScriptedLlm::new(vec![])),
        CompactPolicy::default(),
    );
    runtime
        .sessions()
        .load_or_create_main(HUB_AGENT_ID)
        .await
        .unwrap();

    runtime
        .sessions()
        .append_entries(
            HUB_AGENT_ID,
            MAIN_SESSION_ID,
            vec![
                SessionEntry {
                    seq: 1,
                    role: MessageRole::User,
                    content: "start work".into(),
                    thinking: None,
                    images: Vec::new(),
                    tool_calls: Vec::new(),
                    tool_call_id: None,
                    tool_name: None,
                    tool_path: None,
                    tool_paths: Vec::new(),
                    responses_output: Vec::new(),
                    created_at: Utc::now(),
                },
                SessionEntry {
                    seq: 2,
                    role: MessageRole::Assistant,
                    content: String::new(),
                    thinking: None,
                    images: Vec::new(),
                    tool_calls: vec![ToolCall {
                        id: "c_crash".into(),
                        name: "bash".into(),
                        arguments: json!({"command": "sleep 10"}),
                    }],
                    tool_call_id: None,
                    tool_name: None,
                    tool_path: None,
                    tool_paths: Vec::new(),
                    responses_output: Vec::new(),
                    created_at: Utc::now(),
                },
            ],
        )
        .await
        .unwrap();

    let dag = runtime
        .board()
        .create_dag(crate::domain::CreateDagRequest {
            title: "Crash DAG".into(),
            owner_agent_id: HUB_AGENT_ID.into(),
            session_id: MAIN_SESSION_ID.into(),
            nodes: vec![crate::domain::CreateDagNodeSpec {
                id: Some("n1".into()),
                title: "Interrupted node".into(),
                ..Default::default()
            }],
            ..Default::default()
        })
        .unwrap();
    runtime
        .board()
        .start_dag_node(&dag.id, "n1", HUB_AGENT_ID, "fork-stale")
        .unwrap();

    runtime.recover_on_startup().await.unwrap();

    let recovered = runtime
        .sessions()
        .get(HUB_AGENT_ID, MAIN_SESSION_ID)
        .await
        .unwrap();
    assert!(recovered.dangling_tail_tool_calls().is_empty());
    let tail = recovered.entries.last().unwrap();
    assert_eq!(tail.role, MessageRole::Tool);
    assert_eq!(tail.tool_call_id.as_deref(), Some("c_crash"));

    let dag_after = runtime.board().get_dag(&dag.id).unwrap().unwrap();
    assert_eq!(
        dag_after.nodes[0].status,
        crate::domain::DagNodeStatus::Ready
    );
}

#[tokio::test]
async fn chat_session_compaction_triggers_and_early_error_marks_task_failed() {
    let tmp = tempdir().unwrap();
    let (runtime, _) = build_custom_runtime_for_test(
        &tmp,
        Arc::new(ScriptedLlm::new(vec![])),
        CompactPolicy {
            context_tokens: 1_200,
            soft_watermark_ratio: 0.40,
            keep_recent_entries: 2,
            min_compactable_entries: 2,
        },
    );

    let mut chat = HotSession::new_main(HUB_AGENT_ID);
    chat.id = "chat-subwindow".to_owned();
    let now = Utc::now();
    for seq in 1..=6 {
        chat.entries.push(SessionEntry {
            seq,
            role: if seq % 2 == 1 {
                MessageRole::User
            } else {
                MessageRole::Assistant
            },
            content: format!("chat turn {seq} {}", "payload ".repeat(40)),
            thinking: None,
            images: Vec::new(),
            tool_calls: Vec::new(),
            tool_call_id: None,
            tool_name: None,
            tool_path: None,
            tool_paths: Vec::new(),
            responses_output: Vec::new(),
            created_at: now,
        });
    }
    runtime.sessions().create(&chat).await.unwrap();

    runtime
        .run_turn(
            TurnRequest {
                agent_id: HUB_AGENT_ID.into(),
                session_id: "chat-subwindow".into(),
                message: "hello chat subwindow".into(),
                images: Vec::new(),
                model_override: None,
            },
            None,
        )
        .await
        .unwrap();

    // Give background compact spawn a moment to enqueue task (or fail cleanly), then verify task recorded for chat-subwindow.
    tokio::time::sleep(Duration::from_millis(60)).await;
    let tasks = runtime
        .tasks()
        .list(None, None, Some(HUB_AGENT_ID), 20)
        .unwrap();
    assert!(
        tasks
            .iter()
            .any(|t| t.target_session_id == "chat-subwindow"),
        "expected chat-subwindow to trigger session_compact scheduling"
    );

    // Executing compaction against a missing session hits an early error before run_session_loop;
    // it MUST mark the task Failed cleanly (never stuck Running).
    let outcome = runtime
        .tasks()
        .enqueue_compact(CreateCompactTaskRequest {
            created_by: "test".into(),
            target_agent_id: HUB_AGENT_ID.into(),
            target_session_id: "chat-nonexistent".into(),
            watermark_seq: 1,
            skill_pack: SESSION_COMPACT_CAPABILITY_ID.into(),
            payload: json!({}),
        })
        .unwrap();
    let task = match outcome {
        crate::domain::EnqueueTaskOutcome::Created(t) => t,
        _ => panic!("expected created task"),
    };
    let task_id = task.id.clone();
    let _ = runtime.execute_compact_task(task, None).await;
    let updated = runtime.tasks().get(&task_id).unwrap().unwrap();
    assert_eq!(updated.status, HubTaskStatus::Failed);
    assert!(updated.error.is_some());
}

#[tokio::test]
async fn pluggable_memory_and_knowledge_providers_preserve_kv_prefix_and_route_tools() {
    use super::extensions::{
        KnowledgeCapabilities, KnowledgeHit, KnowledgeProvider, KnowledgeSearchRequest,
        KnowledgeSectionContent, KnowledgeSectionRequest, MemoryScopeContext, PreTurnRecallRequest,
    };

    struct StubMindProvider;

    #[async_trait]
    impl KnowledgeProvider for StubMindProvider {
        fn id(&self) -> &str {
            "stub-kb"
        }
        fn capabilities(&self) -> KnowledgeCapabilities {
            KnowledgeCapabilities {
                supports_vector: true,
                supports_toc: true,
                supports_deep_research: true,
                supports_sync_dir: true,
                supports_memory_loop: true,
            }
        }
        async fn mounted_collections_summary(
            &self,
            _scope: &MemoryScopeContext,
        ) -> Result<String, String> {
            Ok("- `arch-docs` (架构规范): 3 docs".to_owned())
        }
        async fn pre_turn_hints(
            &self,
            _req: &PreTurnRecallRequest,
        ) -> Result<Vec<KnowledgeHit>, String> {
            Ok(vec![KnowledgeHit {
                doc_id: "doc_stub_1".to_owned(),
                collection_id: "arch-docs".to_owned(),
                collection_name: "架构规范".to_owned(),
                title: "部署规范".to_owned(),
                authority: "imported".to_owned(),
                section_id: "sec_1".to_owned(),
                heading_path: "部署规范 > 端口".to_owned(),
                line_start: 10,
                line_end: 20,
                l0_summary: "生产端口规范".to_owned(),
                snippet: "服务默认端口 8200".to_owned(),
                score: 0.88,
                memory_caveats: vec!["最新实测：8200 已启用".to_owned()],
            }])
        }
        async fn search(&self, _req: &KnowledgeSearchRequest) -> Result<Vec<KnowledgeHit>, String> {
            Ok(Vec::new())
        }
        async fn read_section(
            &self,
            req: &KnowledgeSectionRequest,
        ) -> Result<KnowledgeSectionContent, String> {
            Ok(KnowledgeSectionContent {
                doc_id: req.doc_id.clone(),
                title: "部署规范".to_owned(),
                authority: "imported".to_owned(),
                section_id: "sec_1".to_owned(),
                heading_path: "部署规范 > 端口".to_owned(),
                line_start: 10,
                line_end: 20,
                content: "服务默认端口 8200".to_owned(),
                toc: Vec::new(),
                memory_caveats: Vec::new(),
            })
        }
        async fn deep_research(&self, req: &KnowledgeSearchRequest) -> Result<String, String> {
            Ok(format!("kb-deep: {}", req.query))
        }
    }

    let tmp = tempdir().unwrap();
    let workspace = tmp.path().join("workspace");
    std::fs::create_dir_all(&workspace).unwrap();
    let paths = DataPaths::new(tmp.path().join("data"), tmp.path().join("data/test.db"));
    let agents = AgentStore::new(paths.clone());
    agents.ensure_hub_bootstrapped().unwrap();
    let sessions = SessionStore::new(paths.clone());
    let archive = ArchiveStore::open_in_memory().unwrap();
    let memory = MemoryStore::open_in_memory(paths.clone()).unwrap();
    // Locality principle: hot memory lives locally in `astmora-core`!
    memory
        .write_memory(
            &MemoryScope::Agent(HUB_AGENT_ID.to_owned()),
            crate::memory::MemoryKind::Rule,
            "始终使用中文回复",
            crate::memory::MemoryTier::Hot,
        )
        .unwrap();
    // Seed an archived Core memory that matches Turn 1 (`"端口"`), verifying pre-turn recall
    // serves local archived Core hits without hitting any remote MemoryProvider.
    memory
        .write_memory(
            &MemoryScope::User,
            crate::memory::MemoryKind::Fact,
            "历史归档端口结论：8200",
            crate::memory::MemoryTier::Archive,
        )
        .unwrap();
    let tasks = HubTaskStore::open_in_memory(paths).unwrap();
    let caps = dev_fixture_capabilities();

    struct RecordingLlm {
        responses: Mutex<VecDeque<CompletionResponse>>,
        recorded: Arc<Mutex<Vec<CompletionRequest>>>,
    }

    #[async_trait]
    impl LlmClient for RecordingLlm {
        async fn complete(
            &self,
            req: CompletionRequest,
            events: Option<EventSink>,
            _cancel: Option<&mut watch::Receiver<bool>>,
        ) -> Result<CompletionResponse, LlmError> {
            self.recorded.lock().unwrap().push(req.clone());
            let resp = self
                .responses
                .lock()
                .unwrap()
                .pop_front()
                .unwrap_or_else(|| CompletionResponse {
                    id: "fallback".into(),
                    model: req.model.clone(),
                    provider_id: "mock".into(),
                    content: "done".into(),
                    ..Default::default()
                });
            if let Some(tx) = events {
                if !resp.content.is_empty() {
                    let _ = tx.send(LlmStreamEvent::ContentDelta(resp.content.clone()));
                }
            }
            Ok(resp)
        }
    }

    let recorded = Arc::new(Mutex::new(Vec::<CompletionRequest>::new()));
    let llm = Arc::new(RecordingLlm {
        responses: Mutex::new(VecDeque::from([
            CompletionResponse {
                id: "t1".into(),
                model: "mock".into(),
                provider_id: "mock".into(),
                content: "第一轮回复".into(),
                ..Default::default()
            },
            CompletionResponse {
                id: "t2".into(),
                model: "mock".into(),
                provider_id: "mock".into(),
                content: "第二轮回复".into(),
                ..Default::default()
            },
            CompletionResponse {
                id: "t3".into(),
                model: "mock".into(),
                provider_id: "mock".into(),
                content: "卸载后回复".into(),
                ..Default::default()
            },
        ])),
        recorded: recorded.clone(),
    });

    let runtime = Runtime::with_custom_client(
        llm,
        AcpRuntime::new(Default::default()),
        "mock-model",
        agents,
        sessions,
        archive,
        memory,
        tasks,
        caps,
        CompactPolicy::default(),
        workspace,
    );
    let provider = Arc::new(StubMindProvider);
    runtime.set_knowledge_provider(Some(provider));

    // Turn 1
    runtime
        .run_turn(
            TurnRequest {
                agent_id: HUB_AGENT_ID.into(),
                session_id: MAIN_SESSION_ID.into(),
                message: "端口是多少".into(),
                images: Vec::new(),
                model_override: None,
            },
            None,
        )
        .await
        .unwrap();

    // Turn 2 (different query)
    runtime
        .run_turn(
            TurnRequest {
                agent_id: HUB_AGENT_ID.into(),
                session_id: MAIN_SESSION_ID.into(),
                message: "帮我查一下部署规范".into(),
                images: Vec::new(),
                model_override: None,
            },
            None,
        )
        .await
        .unwrap();

    // Detach provider and run Turn 3
    runtime.set_knowledge_provider(None);
    runtime
        .run_turn(
            TurnRequest {
                agent_id: HUB_AGENT_ID.into(),
                session_id: MAIN_SESSION_ID.into(),
                message: "热卸载测试".into(),
                images: Vec::new(),
                model_override: None,
            },
            None,
        )
        .await
        .unwrap();

    tokio::time::sleep(Duration::from_millis(80)).await;

    let reqs = recorded.lock().unwrap();
    assert_eq!(reqs.len(), 3);
    // 1. KnowledgeProvider tools mounted on Turn 1 & 2, removed on Turn 3; `memory_deep_recall` NEVER mounted!
    assert!(reqs[0].tools.iter().any(|t| t.name == "kb_search"));
    assert!(reqs[0].tools.iter().any(|t| t.name == "kb_read_section"));
    assert!(reqs[0].tools.iter().any(|t| t.name == "kb_deep_research"));
    assert!(!reqs[0].tools.iter().any(|t| t.name == "memory_deep_recall"));
    assert!(!reqs[2].tools.iter().any(|t| t.name == "kb_search"));
    // 2. System prompt AND Turn 1 prefix (including `<memory-recall>` & `<kb-hints>`) remain 100% BYTE-IDENTICAL in Turn 2!
    assert_eq!(reqs[0].messages[0].content, reqs[1].messages[0].content);
    assert_eq!(
        reqs[1].messages[..reqs[0].messages.len()],
        reqs[0].messages[..],
        "Turn 1 tail notes (<memory-recall>/<kb-hints>) drifted on Turn 2 and would break KV cache!"
    );
    assert!(reqs[0].messages[0].content.contains("始终使用中文回复"));
    assert!(reqs[0].messages[0].content.contains("arch-docs"));
    assert!(!reqs[0].messages[0].content.contains("mem_stub_1"));
    // 3. Per-turn Core archived recall & KB hints were appended to Turn 1 user tail.
    let turn1_user = reqs[0].messages.last().unwrap().content.as_str();
    assert!(turn1_user.contains("<memory-recall>"));
    assert!(turn1_user.contains("历史归档端口结论：8200"));
    assert!(!turn1_user.contains("最新实测结论：端口 8200"));
    assert!(turn1_user.contains("<kb-hints>"));
    assert!(turn1_user.contains("doc_stub_1"));
    assert!(turn1_user.contains("memory caveat"));
}

#[tokio::test]
async fn api_turn_records_kernel_metrics_including_doom_loop_and_tokens() {
    let tmp = tempdir().unwrap();
    let workspace = tmp.path().join("ws");
    std::fs::create_dir_all(&workspace).unwrap();
    let paths = DataPaths::new(tmp.path().join("data"), tmp.path().join("data/test.db"));
    let agents = AgentStore::new(paths.clone());
    agents.ensure_hub_bootstrapped().unwrap();
    let mut coder = crate::domain::AgentConfig::default_hub();
    coder.id = "coder".into();
    coder.name = "Coder".into();
    coder.is_hub = false;
    coder.category = "engineering".into();
    coder.plugins = vec!["coding".into()];
    agents.create(coder).unwrap();

    let sessions = SessionStore::new(paths.clone());
    sessions.load_or_create_main("coder").await.unwrap();
    let archive = ArchiveStore::open_in_memory().unwrap();
    let memory = MemoryStore::open_in_memory(paths.clone()).unwrap();
    let tasks = HubTaskStore::open_in_memory(paths).unwrap();
    let caps = dev_fixture_capabilities();

    // First turn: 1 ok round with cached_tokens; Second turn: repeated failing edit triggers doom_loop.
    let repeated_edit = ToolCall {
        id: "call_edit".into(),
        name: "edit".into(),
        arguments: json!({
            "path": "missing.rs",
            "old_text": "foo",
            "new_text": "bar",
        }),
    };
    let mut responses = vec![CompletionResponse {
        id: "ok1".into(),
        model: "minimax-m3.1-flash".into(),
        provider_id: "mock".into(),
        content: "all good".into(),
        usage: Some(crate::llm::TokenUsage {
            prompt_tokens: 5000,
            completion_tokens: 100,
            total_tokens: 5100,
            cached_tokens: Some(4500),
            reasoning_tokens: None,
        }),
        ..Default::default()
    }];
    for i in 0..8 {
        responses.push(CompletionResponse {
            id: format!("loop_{i}"),
            model: "minimax-m3.1-flash".into(),
            provider_id: "mock".into(),
            tool_calls: vec![ToolCall {
                id: format!("c_{i}"),
                name: repeated_edit.name.clone(),
                arguments: repeated_edit.arguments.clone(),
            }],
            usage: Some(crate::llm::TokenUsage {
                prompt_tokens: 1000,
                completion_tokens: 50,
                total_tokens: 1050,
                cached_tokens: Some(500),
                reasoning_tokens: None,
            }),
            ..Default::default()
        });
    }
    let llm = Arc::new(ScriptedLlm::new(responses));
    let runtime = Runtime::with_custom_client(
        llm,
        AcpRuntime::new(Default::default()),
        "minimax-m3.1-flash",
        agents,
        sessions,
        archive.clone(),
        memory,
        tasks,
        caps,
        CompactPolicy::default(),
        &workspace,
    );

    runtime
        .run_turn(
            TurnRequest {
                agent_id: "coder".into(),
                session_id: MAIN_SESSION_ID.into(),
                message: "hello".into(),
                images: vec![],
                model_override: None,
            },
            None,
        )
        .await
        .unwrap();

    let out2 = runtime
        .run_turn(
            TurnRequest {
                agent_id: "coder".into(),
                session_id: MAIN_SESSION_ID.into(),
                message: "edit missing file".into(),
                images: vec![],
                model_override: None,
            },
            None,
        )
        .await
        .unwrap();
    assert!(out2
        .content
        .contains("Stopped turn after repeated tool loop"));

    let rows = archive.recent_kernel_metrics(10).unwrap();
    assert_eq!(rows.len(), 2);
    // Newest first (turn 2 = doom_loop, turn 1 = ok)
    assert_eq!(rows[0].outcome, "doom_loop");
    assert!(rows[0].doom_loop_hits >= 2);
    assert!(rows[0].edit_mismatches >= 3);
    assert!(rows[0].tool_errors >= 3);
    assert_eq!(rows[0].engine, "api");

    assert_eq!(rows[1].outcome, "ok");
    assert_eq!(rows[1].prompt_tokens, 5000);
    assert_eq!(rows[1].cached_tokens, 4500);
    assert!((rows[1].cache_hit_ratio - 0.90).abs() < 1e-6);
}

#[tokio::test]
async fn acp_turn_wires_mind_recall_core_memory_ingest_episode_and_kernel_metrics() {
    use super::extensions::{
        KnowledgeCapabilities, KnowledgeHit, KnowledgeProvider, KnowledgeSearchRequest,
        KnowledgeSectionContent, KnowledgeSectionRequest, MemoryScopeContext, PreTurnRecallRequest,
    };

    struct StubMind;

    #[async_trait]
    impl KnowledgeProvider for StubMind {
        fn id(&self) -> &str {
            "stub-kb-acp"
        }
        fn capabilities(&self) -> KnowledgeCapabilities {
            KnowledgeCapabilities::default()
        }
        async fn mounted_collections_summary(
            &self,
            _scope: &MemoryScopeContext,
        ) -> Result<String, String> {
            Ok("- `docs` (Docs): 2 docs".to_owned())
        }
        async fn pre_turn_hints(
            &self,
            _req: &PreTurnRecallRequest,
        ) -> Result<Vec<KnowledgeHit>, String> {
            Ok(vec![KnowledgeHit {
                doc_id: "doc_acp_1".into(),
                collection_id: "docs".into(),
                collection_name: "Docs".into(),
                title: "KB Hint".into(),
                authority: "imported".into(),
                section_id: "s1".into(),
                heading_path: "Sec".into(),
                line_start: 1,
                line_end: 5,
                l0_summary: "ACP 知识提示".into(),
                snippet: "KB 8200".into(),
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
        async fn deep_research(&self, _req: &KnowledgeSearchRequest) -> Result<String, String> {
            Ok(String::new())
        }
    }

    struct CaptureAcp(Arc<Mutex<Vec<crate::llm::AcpTurnRequest>>>);

    #[async_trait]
    impl RemoteAcpExecutor for CaptureAcp {
        fn list_agents(&self, _device_id: &str) -> Vec<crate::llm::AcpAgentInfo> {
            vec![crate::llm::AcpAgentInfo {
                id: "claude".into(),
                name: "Claude".into(),
                available: true,
                modes: vec![],
                models: vec![],
                current_mode: None,
                current_model: None,
            }]
        }
        async fn probe_agent(
            &self,
            device_id: &str,
            acp_agent: &str,
        ) -> Option<crate::llm::AcpAgentInfo> {
            self.list_agents(device_id)
                .into_iter()
                .find(|a| a.id == acp_agent)
        }
        async fn run_turn(
            &self,
            _device_id: &str,
            request: crate::llm::AcpTurnRequest,
            events: Option<tokio::sync::mpsc::UnboundedSender<crate::llm::AcpEvent>>,
            _cancel: Option<&mut tokio::sync::watch::Receiver<bool>>,
        ) -> Result<crate::llm::AcpTurnOutcome, crate::llm::AcpError> {
            self.0.lock().unwrap().push(request);
            if let Some(tx) = events {
                let _ = tx.send(crate::llm::AcpEvent::ToolFinished {
                    call_id: "tc1".into(),
                    name: "edit".into(),
                    detail: String::new(),
                    output: "target snippet not found".into(),
                    ok: false,
                });
            }
            Ok(crate::llm::AcpTurnOutcome {
                session_id: "acp-sid-1".into(),
                content: "ACP 执行完成".into(),
                thinking: String::new(),
                stop_reason: "end_turn".into(),
                reused_session: false,
                usage: Some(crate::llm::AcpUsage {
                    used_tokens: Some(4200),
                    context_size: Some(200_000),
                }),
                current_mode: None,
                current_model: Some("claude-sonnet-4".into()),
            })
        }
        async fn close_window(&self, _device_id: &str, _agent_id: &str, _window_id: &str) {}
    }

    let tmp = tempdir().unwrap();
    let workspace = tmp.path().join("ws");
    std::fs::create_dir_all(&workspace).unwrap();
    let paths = DataPaths::new(tmp.path().join("data"), tmp.path().join("data/test.db"));
    let agents = AgentStore::new(paths.clone());
    agents.ensure_hub_bootstrapped().unwrap();
    let mut acp_agent_cfg = crate::domain::AgentConfig::default_hub();
    acp_agent_cfg.id = "acp-lead".into();
    acp_agent_cfg.name = "ACP Lead".into();
    acp_agent_cfg.is_hub = false;
    acp_agent_cfg.engine = SessionEngine::Acp {
        agent_id: "claude".into(),
    };
    acp_agent_cfg.device_id = Some("dev-local-mock".into());
    agents.create(acp_agent_cfg).unwrap();

    let sessions = SessionStore::new(paths.clone());
    sessions.load_or_create_main("acp-lead").await.unwrap();
    let archive = ArchiveStore::open_in_memory().unwrap();
    let memory = MemoryStore::open_in_memory(paths.clone()).unwrap();
    memory
        .write_memory(
            &MemoryScope::Agent("acp-lead".to_owned()),
            crate::memory::MemoryKind::Rule,
            "ACP 必须接入本地 Core 热记忆。",
            crate::memory::MemoryTier::Hot,
        )
        .unwrap();
    memory
        .write_memory(
            &MemoryScope::User,
            crate::memory::MemoryKind::Fact,
            "CORE_ACP_ARCHIVE_MARKER: 本地记忆注入",
            crate::memory::MemoryTier::Archive,
        )
        .unwrap();
    let tasks = HubTaskStore::open_in_memory(paths).unwrap();
    let caps = dev_fixture_capabilities();
    let runtime = Runtime::with_custom_client(
        Arc::new(ScriptedLlm::new(vec![])),
        AcpRuntime::new(Default::default()),
        "mock",
        agents,
        sessions,
        archive.clone(),
        memory,
        tasks,
        caps,
        CompactPolicy::default(),
        &workspace,
    );

    let captured_reqs = Arc::new(Mutex::new(Vec::new()));
    runtime.set_remote_acp_executor(Some(Arc::new(CaptureAcp(captured_reqs.clone()))));
    let mind = Arc::new(StubMind);
    runtime.set_knowledge_provider(Some(mind));

    let out = runtime
        .run_turn(
            TurnRequest {
                agent_id: "acp-lead".into(),
                session_id: MAIN_SESSION_ID.into(),
                message: "检查 ACP 记忆注入".into(),
                images: vec![],
                model_override: None,
            },
            None,
        )
        .await
        .unwrap();
    assert_eq!(out.content, "ACP 执行完成");
    tokio::time::sleep(Duration::from_millis(80)).await;

    let reqs = captured_reqs.lock().unwrap();
    assert_eq!(reqs.len(), 1);
    let boot = reqs[0].bootstrap_prompt.as_deref().unwrap();
    assert!(
        boot.contains("ACP 必须接入本地 Core 热记忆"),
        "missing local core hot memory: {boot}"
    );
    assert!(
        boot.contains("Mounted Knowledge Bases"),
        "missing mounted KB section: {boot}"
    );
    assert!(!boot.contains("Persistent Core Memory"));
    assert!(boot.contains("<memory-recall>"));
    assert!(boot.contains("CORE_ACP_ARCHIVE_MARKER"));
    assert!(!boot.contains("ACP 记忆命中内容：8200"));
    assert!(boot.contains("<kb-hints>"));
    assert!(reqs[0].prompt.contains("<memory-recall>"));
    assert!(reqs[0].prompt.contains("<kb-hints>"));

    let metrics = archive.recent_kernel_metrics(5).unwrap();
    assert_eq!(metrics.len(), 1);
    assert_eq!(metrics[0].engine, "acp:claude");
    assert_eq!(metrics[0].model, "claude-sonnet-4");
    assert_eq!(metrics[0].prompt_tokens, 4200);
    assert_eq!(metrics[0].tool_calls, 1);
    assert_eq!(metrics[0].tool_errors, 1);
    assert_eq!(metrics[0].edit_mismatches, 1);
    assert_eq!(metrics[0].mind_hits, 2);
    assert_eq!(metrics[0].outcome, "ok");
}

#[tokio::test]
async fn lean_task_window_skips_attention_friction_and_activate_tools_unlocks_next_round() {
    let tmp = tempdir().unwrap();
    let workspace = tmp.path().join("ws");
    std::fs::create_dir_all(&workspace).unwrap();

    let paths = DataPaths::from_data_dir(tmp.path().join(".data"));
    let agents = AgentStore::new(paths.clone());
    agents.ensure_hub_bootstrapped().unwrap();
    let mut coder = crate::domain::AgentConfig::default_hub();
    coder.id = "coder".into();
    coder.name = "Coder".into();
    coder.is_hub = false;
    coder.category = "engineering".into();
    agents.save(&coder).unwrap();

    let sessions = SessionStore::new(paths.clone());
    sessions.load_or_create_main(&coder.id).await.unwrap();
    let archive = ArchiveStore::open(paths.db_path()).unwrap();
    let memory = MemoryStore::open(paths.clone()).unwrap();
    let tasks = HubTaskStore::open(paths.clone()).unwrap();
    let caps = dev_fixture_capabilities();

    struct CaptureToolsLlm {
        step: std::sync::atomic::AtomicUsize,
        round_tools: Mutex<Vec<Vec<String>>>,
        saw_attention_error: Mutex<bool>,
    }

    #[async_trait]
    impl LlmClient for CaptureToolsLlm {
        async fn complete(
            &self,
            req: CompletionRequest,
            _events: Option<EventSink>,
            _cancel: Option<&mut watch::Receiver<bool>>,
        ) -> Result<CompletionResponse, LlmError> {
            let names: Vec<String> = req.tools.iter().map(|t| t.name.clone()).collect();
            self.round_tools.lock().unwrap().push(names);
            for m in &req.messages {
                if m.content.contains("[Attention Gate]") {
                    *self.saw_attention_error.lock().unwrap() = true;
                }
            }
            let s = self.step.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            match s {
                0 => Ok(CompletionResponse {
                    id: "lean-0".into(),
                    model: req.model,
                    provider_id: "mock".into(),
                    tool_calls: vec![
                        ToolCall {
                            id: "tc-write".into(),
                            name: "write".into(),
                            arguments: json!({ "path": "hello.txt", "content": "hi\n" }),
                        },
                        ToolCall {
                            id: "tc-act".into(),
                            name: "activate_tools".into(),
                            arguments: json!({ "groups": ["web"] }),
                        },
                    ],
                    ..Default::default()
                }),
                _ => Ok(CompletionResponse {
                    id: "lean-1".into(),
                    model: req.model,
                    provider_id: "mock".into(),
                    content: "done cleanly".into(),
                    ..Default::default()
                }),
            }
        }
    }

    let llm = Arc::new(CaptureToolsLlm {
        step: std::sync::atomic::AtomicUsize::new(0),
        round_tools: Mutex::new(Vec::new()),
        saw_attention_error: Mutex::new(false),
    });
    let runtime = Runtime::with_custom_client(
        llm.clone(),
        AcpRuntime::new(Default::default()),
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
    runtime.set_strict_attention_gate(true);

    let chat_sess = runtime
        .create_chat_session(&coder.id, Some("write hello file"))
        .await
        .unwrap();

    let out = runtime
        .run_turn(
            TurnRequest {
                agent_id: coder.id.clone(),
                session_id: chat_sess.id.clone(),
                message: "write hello.txt".into(),
                images: vec![],
                model_override: None,
            },
            None,
        )
        .await
        .unwrap();

    assert_eq!(out.content, "done cleanly");
    assert_eq!(
        std::fs::read_to_string(workspace.join("hello.txt")).unwrap(),
        "hi\n"
    );
    assert!(
        !*llm.saw_attention_error.lock().unwrap(),
        "lean window must NOT trigger [Attention Gate]"
    );

    let rounds = llm.round_tools.lock().unwrap();
    assert_eq!(rounds.len(), 2);
    assert!(!rounds[0].iter().any(|t| t == "web_search"));
    assert!(rounds[0].iter().any(|t| t == "activate_tools"));
    assert!(
        rounds[1].iter().any(|t| t == "web_search"),
        "round 2 must unlock web_search: {:?}",
        rounds[1]
    );
    assert!(rounds[1].iter().any(|t| t == "web_fetch"));

    let att = runtime
        .board
        .get_attention(&coder.id, &chat_sess.id)
        .unwrap();
    assert!(
        att.is_idle(),
        "auto-focus must auto-clear cleanly at end of turn: {att:?}"
    );
}

#[tokio::test]
async fn lean_window_omits_board_state_credentials_schema_and_batches_contiguous_edit_lsp() {
    let tmp = tempdir().unwrap();
    let workspace = tmp.path().join("ws");
    std::fs::create_dir_all(&workspace).unwrap();

    let paths = DataPaths::from_data_dir(tmp.path().join(".data"));
    let agents = AgentStore::new(paths.clone());
    agents.ensure_hub_bootstrapped().unwrap();
    let mut coder = crate::domain::AgentConfig::default_hub();
    coder.id = "coder".into();
    coder.name = "Coder".into();
    coder.is_hub = false;
    coder.category = "engineering".into();
    agents.save(&coder).unwrap();

    let sessions = SessionStore::new(paths.clone());
    sessions.load_or_create_main(&coder.id).await.unwrap();
    let archive = ArchiveStore::open(paths.db_path()).unwrap();
    let memory = MemoryStore::open(paths.clone()).unwrap();
    let tasks = HubTaskStore::open(paths.clone()).unwrap();
    let caps = dev_fixture_capabilities();

    struct InspectBatchLlm {
        step: std::sync::atomic::AtomicUsize,
        saw_board_state: Mutex<bool>,
        bash_has_credentials_prop: Mutex<Option<bool>>,
        tool_results: Mutex<Vec<(String, String)>>,
    }

    #[async_trait]
    impl LlmClient for InspectBatchLlm {
        async fn complete(
            &self,
            req: CompletionRequest,
            _events: Option<EventSink>,
            _cancel: Option<&mut watch::Receiver<bool>>,
        ) -> Result<CompletionResponse, LlmError> {
            for m in &req.messages {
                if m.content.contains("<board-state>") {
                    *self.saw_board_state.lock().unwrap() = true;
                }
                if m.role == crate::llm::MessageRole::Tool {
                    self.tool_results.lock().unwrap().push((
                        m.tool_call_id.clone().unwrap_or_default(),
                        m.content.clone(),
                    ));
                }
            }
            if let Some(bash_def) = req.tools.iter().find(|t| t.name == "bash") {
                let has_cred = bash_def
                    .parameters
                    .pointer("/properties/credentials")
                    .is_some();
                *self.bash_has_credentials_prop.lock().unwrap() = Some(has_cred);
            }
            let s = self.step.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            match s {
                0 => Ok(CompletionResponse {
                    id: "batch-0".into(),
                    model: req.model,
                    provider_id: "mock".into(),
                    tool_calls: vec![
                        ToolCall {
                            id: "w1".into(),
                            name: "write".into(),
                            arguments: json!({ "path": "a.json", "content": "{bad_a\n" }),
                        },
                        ToolCall {
                            id: "w2".into(),
                            name: "write".into(),
                            arguments: json!({ "path": "b.json", "content": "{bad_b\n" }),
                        },
                    ],
                    ..Default::default()
                }),
                _ => Ok(CompletionResponse {
                    id: "batch-1".into(),
                    model: req.model,
                    provider_id: "mock".into(),
                    content: "finished".into(),
                    ..Default::default()
                }),
            }
        }
    }

    let llm = Arc::new(InspectBatchLlm {
        step: std::sync::atomic::AtomicUsize::new(0),
        saw_board_state: Mutex::new(false),
        bash_has_credentials_prop: Mutex::new(None),
        tool_results: Mutex::new(Vec::new()),
    });
    let runtime = Runtime::with_custom_client(
        llm.clone(),
        AcpRuntime::new(Default::default()),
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
    // Attach a non-empty DAG on the board; lean chat-* windows must still omit `<board-state>`.
    runtime
        .board
        .create_dag(crate::domain::CreateDagRequest {
            id: None,
            title: "Unrelated Main DAG".into(),
            detail: None,
            owner_agent_id: coder.id.clone(),
            session_id: crate::domain::MAIN_SESSION_ID.into(),
            nodes: vec![crate::domain::CreateDagNodeSpec {
                id: Some("n1".into()),
                title: "Main node".into(),
                detail: None,
                depends_on: vec![],
            }],
        })
        .unwrap();

    let chat_sess = runtime
        .create_chat_session(&coder.id, Some("batch lsp check"))
        .await
        .unwrap();

    let out = runtime
        .run_turn(
            TurnRequest {
                agent_id: coder.id.clone(),
                session_id: chat_sess.id.clone(),
                message: "write two json files".into(),
                images: vec![],
                model_override: None,
            },
            None,
        )
        .await
        .unwrap();
    assert_eq!(out.content, "finished");
    assert!(
        !*llm.saw_board_state.lock().unwrap(),
        "lean chat-* window must skip <board-state> unless orchestration is activated"
    );
    assert_eq!(
        *llm.bash_has_credentials_prop.lock().unwrap(),
        Some(false),
        "bash tool schema must omit credentials property when vault is empty"
    );

    let results = llm.tool_results.lock().unwrap();
    let w1_out = &results.iter().find(|(id, _)| id == "w1").unwrap().1;
    let w2_out = &results.iter().find(|(id, _)| id == "w2").unwrap().1;
    let w1_json: Value = serde_json::from_str(w1_out).unwrap();
    let w2_json: Value = serde_json::from_str(w2_out).unwrap();
    assert!(
        w1_json.get("diagnostics").is_none(),
        "intermediate edit w1 must defer LSP: {w1_out}"
    );
    let sum2 = w2_json["diagnostics_summary"].as_str().unwrap_or("");
    assert!(
        sum2.contains("a.json") && sum2.contains("b.json"),
        "final edit w2 must receive batched diagnostics for both a.json and b.json: {w2_out}"
    );

    assert!(workspace.join("a.json").exists());
    assert!(workspace.join("b.json").exists());
    let rewind = runtime
        .rewind_to_checkpoint(&coder.id, &chat_sess.id, None, true)
        .await
        .unwrap();
    assert_eq!(rewind.deleted_files.len(), 2);
    assert!(!workspace.join("a.json").exists());
    assert!(!workspace.join("b.json").exists());
}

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
    let compact_ctx = super::compact::CompactTaskContext {
        task_id: "t_core_only".into(),
        target_agent_id: HUB_AGENT_ID.into(),
        target_session_id: MAIN_SESSION_ID.into(),
        watermark_seq: max_seq,
        before_tokens: sess.estimated_tokens(),
        before_entries: sess.entries.len(),
    };
    let fold_seqs: Vec<i64> = sess.entries.iter().map(|e| e.seq).collect();
    let apply_out = super::compact::execute_compact_apply(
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
    use super::extensions::{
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
    use super::engine::resolve_max_turn_tokens_from;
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

#[tokio::test]
async fn memory_write_returns_similar_existing_hints_and_hybrid_pre_turn_recall_works_with_mock_embedder(
) {
    use crate::{domain::AgentConfig, llm::AcpCatalog};
    use axum::{routing::post, Json, Router};

    async fn mock_embeddings(Json(body): Json<Value>) -> Json<Value> {
        let embed_one = |s: &str| -> Vec<f32> {
            let low = s.to_ascii_lowercase();
            if low.contains("pg_bouncer") || low.contains("concurrency") {
                vec![0.0, 1.0, 0.0]
            } else if low.contains("redis") || low.contains("caching") {
                vec![0.0, 0.0, 1.0]
            } else {
                vec![1.0, 0.0, 0.0]
            }
        };
        if let Some(arr) = body["input"].as_array() {
            let items: Vec<Value> = arr
                .iter()
                .enumerate()
                .map(|(i, v)| {
                    json!({
                        "index": i,
                        "embedding": embed_one(v.as_str().unwrap_or("")),
                    })
                })
                .collect();
            Json(json!({ "data": items }))
        } else {
            Json(json!({
                "data": [{
                    "index": 0,
                    "embedding": embed_one(body["input"].as_str().unwrap_or("")),
                }]
            }))
        }
    }

    let app = Router::new().route("/v1/embeddings", post(mock_embeddings));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let dir = tempdir().unwrap();
    let workspace = dir.path().join("ws");
    std::fs::create_dir_all(&workspace).unwrap();
    let paths = DataPaths::from_data_dir(dir.path());
    let caps = CapabilityRegistry::new(dir.path().join("caps"));
    let agents = AgentStore::new(paths.clone());
    agents
        .create(AgentConfig {
            id: HUB_AGENT_ID.into(),
            name: "Hub".into(),
            nickname: None,
            description: "hub".into(),
            is_hub: true,
            model: Some("mock".into()),
            reasoning_effort: None,
            engine: SessionEngine::Api,
            device_id: None,
            workspace: Some(workspace.display().to_string()),
            category: "meta".into(),
            blueprint_id: None,
            blueprint_version: None,
            permission_mode: None,
            persona: String::new(),
            workflow: String::new(),
            system_prompt: Some("You are helpful.".into()),
            extra_skills: Vec::new(),
            plugins: Vec::new(),
            owned_projects: Vec::new(),
            collab_peers: Vec::new(),
            trigger: TriggerMode::EventOnly,
            created_at: Utc::now(),
            updated_at: Utc::now(),
        })
        .unwrap();
    let sessions = SessionStore::new(paths.clone());
    sessions.load_or_create_main(HUB_AGENT_ID).await.unwrap();
    let archive = ArchiveStore::open_in_memory().unwrap();
    let memory = MemoryStore::open_in_memory(paths.clone()).unwrap();
    let tasks = HubTaskStore::open_in_memory(paths.clone()).unwrap();

    // Seed two archive memories with ZERO lexical overlap with later query.
    let sem_target = memory
        .write_memory(
            &MemoryScope::User,
            crate::memory::MemoryKind::Fact,
            "pg_bouncer pool ceiling sits at forty connections",
            crate::memory::MemoryTier::Archive,
        )
        .unwrap();
    memory
        .write_memory(
            &MemoryScope::User,
            crate::memory::MemoryKind::Fact,
            "frontend webpack chunks split vendor modules",
            crate::memory::MemoryTier::Archive,
        )
        .unwrap();

    struct HybridCaptureLlm {
        responses: Mutex<VecDeque<CompletionResponse>>,
        requests: Mutex<Vec<CompletionRequest>>,
    }

    #[async_trait]
    impl LlmClient for HybridCaptureLlm {
        async fn complete(
            &self,
            req: CompletionRequest,
            _events: Option<EventSink>,
            _cancel: Option<&mut watch::Receiver<bool>>,
        ) -> Result<CompletionResponse, LlmError> {
            self.requests.lock().unwrap().push(req);
            Ok(self
                .responses
                .lock()
                .unwrap()
                .pop_front()
                .unwrap_or_default())
        }
    }

    let llm = Arc::new(HybridCaptureLlm {
        responses: Mutex::new(
            vec![
                // Turn 1: reply directly after seeing semantic pre-turn recall
                CompletionResponse {
                    id: "t1".into(),
                    model: "mock".into(),
                    provider_id: "mock".into(),
                    content: "Checked.".into(),
                    ..Default::default()
                },
                // Turn 2: call memory_write twice (overlapping semantic + lexical entry)
                CompletionResponse {
                    id: "t2-write1".into(),
                    model: "mock".into(),
                    provider_id: "mock".into(),
                    tool_calls: vec![ToolCall {
                        id: "tc-mw-1".into(),
                        name: "memory_write".into(),
                        arguments: json!({
                            "scope": "user",
                            "kind": "fact",
                            "tier": "hot",
                            "content": "redis cluster handles session caching on 6379"
                        }),
                    }],
                    ..Default::default()
                },
                CompletionResponse {
                    id: "t2-write2".into(),
                    model: "mock".into(),
                    provider_id: "mock".into(),
                    tool_calls: vec![ToolCall {
                        id: "tc-mw-2".into(),
                        name: "memory_write".into(),
                        arguments: json!({
                            "scope": "user",
                            "kind": "fact",
                            "tier": "hot",
                            "content": "primary response caching cluster moved to sentinel"
                        }),
                    }],
                    ..Default::default()
                },
                CompletionResponse {
                    id: "t2-done".into(),
                    model: "mock".into(),
                    provider_id: "mock".into(),
                    content: "Stored.".into(),
                    ..Default::default()
                },
            ]
            .into(),
        ),
        requests: Mutex::new(Vec::new()),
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
        &workspace,
    );
    runtime.set_memory_embedder(crate::memory::MemoryEmbedder::new(
        format!("http://{addr}/v1"),
        "bge-m3",
        None,
    ));

    let embedded_count = runtime.backfill_memory_embeddings(16).await;
    assert_eq!(embedded_count, 2);

    // Turn 1: Query shares zero lexical words with `sem_target`, but shares semantic vector!
    runtime
        .run_turn(
            TurnRequest {
                agent_id: HUB_AGENT_ID.into(),
                session_id: MAIN_SESSION_ID.into(),
                message: "how should concurrency limits work".into(),
                images: vec![],
                model_override: None,
            },
            None,
        )
        .await
        .unwrap();

    // Activate memory tools for Turn 2 and test similar_existing conflict detection.
    runtime
        .sessions()
        .activate_tool_groups(HUB_AGENT_ID, MAIN_SESSION_ID, &["memory".into()])
        .await
        .unwrap();
    runtime
        .run_turn(
            TurnRequest {
                agent_id: HUB_AGENT_ID.into(),
                session_id: MAIN_SESSION_ID.into(),
                message: "record redis caching policy".into(),
                images: vec![],
                model_override: None,
            },
            None,
        )
        .await
        .unwrap();

    let captured = llm.requests.lock().unwrap();
    let t1_user_text = captured[0]
        .messages
        .iter()
        .filter(|m| m.role == MessageRole::User)
        .map(|m| m.content.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        t1_user_text.contains("<memory-recall>") && t1_user_text.contains(&sem_target.content),
        "expected semantic pre-turn recall of '{}', got:\n{}",
        sem_target.content,
        t1_user_text
    );
    assert!(
        !t1_user_text.contains("webpack"),
        "unrelated archive entry should not match semantic recall: {t1_user_text}"
    );

    let last_req = captured.last().unwrap();
    let mw2_tool_result = last_req
        .messages
        .iter()
        .rev()
        .find(|m| m.role == MessageRole::Tool && m.tool_call_id.as_deref() == Some("tc-mw-2"))
        .expect("second memory_write tool output");
    assert!(
        mw2_tool_result.content.contains("similar_existing")
            && mw2_tool_result.content.contains("6379"),
        "expected similar_existing semantic hint on second write, got: {}",
        mw2_tool_result.content
    );
}

#[tokio::test]
async fn session_memory_distiller_extracts_preferences_rejects_noise_and_persists_restart_safe_watermark(
) {
    use crate::{domain::AgentConfig, llm::AcpCatalog};

    struct DistillMockLlm {
        distill_calls: std::sync::atomic::AtomicUsize,
    }

    #[async_trait]
    impl LlmClient for DistillMockLlm {
        async fn complete(
            &self,
            req: CompletionRequest,
            _events: Option<EventSink>,
            _cancel: Option<&mut watch::Receiver<bool>>,
        ) -> Result<CompletionResponse, LlmError> {
            if req.window_id.as_deref() == Some("distill:main") {
                self.distill_calls
                    .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                let payload = json!({
                    "operations": [
                        {
                            "action": "add",
                            "scope": "user",
                            "kind": "rule",
                            "tier": "hot",
                            "pinned": true,
                            "confidence": 0.95,
                            "content": "Rust 回复请用简洁中文，前端包管理器统一用 pnpm"
                        },
                        {
                            "action": "add",
                            "scope": "agent:coder",
                            "kind": "fact",
                            "tier": "hot",
                            "confidence": 0.95,
                            "content": "test result: ok. 42 passed; 0 failed"
                        },
                        {
                            "action": "add",
                            "scope": "agent:other-secret",
                            "kind": "fact",
                            "tier": "hot",
                            "confidence": 0.95,
                            "content": "cross agent memory write must be blocked"
                        },
                        {
                            "action": "add",
                            "scope": "user",
                            "kind": "fact",
                            "tier": "hot",
                            "confidence": 0.95,
                            "content": "tiny"
                        }
                    ]
                });
                return Ok(CompletionResponse {
                    id: "distill-1".into(),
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
                content: "明白，已按偏好执行。".into(),
                ..Default::default()
            })
        }
    }

    let dir = tempdir().unwrap();
    let workspace = dir.path().join("ws");
    std::fs::create_dir_all(&workspace).unwrap();
    let paths = DataPaths::from_data_dir(dir.path());
    let shared_db = crate::domain::open_shared_sqlite(paths.db_path()).unwrap();
    let agents = AgentStore::new(paths.clone());
    agents
        .create(AgentConfig {
            id: "coder".into(),
            name: "Coder".into(),
            nickname: None,
            description: "rust coder".into(),
            is_hub: false,
            model: Some("mock".into()),
            reasoning_effort: None,
            engine: SessionEngine::Api,
            device_id: None,
            workspace: Some(workspace.display().to_string()),
            category: "engineering".into(),
            blueprint_id: None,
            blueprint_version: None,
            permission_mode: None,
            persona: String::new(),
            workflow: String::new(),
            system_prompt: Some("You code cleanly.".into()),
            extra_skills: Vec::new(),
            plugins: Vec::new(),
            owned_projects: Vec::new(),
            collab_peers: Vec::new(),
            trigger: TriggerMode::EventOnly,
            created_at: Utc::now(),
            updated_at: Utc::now(),
        })
        .unwrap();

    let build_runtime = |llm: Arc<DistillMockLlm>| {
        let caps = CapabilityRegistry::new(dir.path().join("caps"));
        let agents_s = AgentStore::new(paths.clone());
        let sessions_s = SessionStore::new(paths.clone());
        let archive_s = ArchiveStore::from_shared(shared_db.clone()).unwrap();
        let memory_s = MemoryStore::from_shared(paths.clone(), shared_db.clone()).unwrap();
        let tasks_s = HubTaskStore::from_shared(paths.clone(), shared_db.clone()).unwrap();
        Runtime::with_custom_client(
            llm,
            AcpRuntime::new(AcpCatalog::default()),
            "mock",
            agents_s,
            sessions_s,
            archive_s,
            memory_s,
            tasks_s,
            caps,
            CompactPolicy::default(),
            &workspace,
        )
    };

    let llm = Arc::new(DistillMockLlm {
        distill_calls: std::sync::atomic::AtomicUsize::new(0),
    });
    let runtime = build_runtime(llm.clone());
    runtime
        .sessions()
        .load_or_create_main("coder")
        .await
        .unwrap();

    runtime
        .run_turn(
            TurnRequest {
                agent_id: "coder".into(),
                session_id: MAIN_SESSION_ID.into(),
                message: "请记住：我的 Rust 回复用简洁中文，前端包管理用 pnpm".into(),
                images: vec![],
                model_override: None,
            },
            None,
        )
        .await
        .unwrap();
    runtime
        .run_turn(
            TurnRequest {
                agent_id: "coder".into(),
                session_id: MAIN_SESSION_ID.into(),
                message: "好的，顺便跑下测试看看".into(),
                images: vec![],
                model_override: None,
            },
            None,
        )
        .await
        .unwrap();

    let mut cfg = super::MemoryDistillConfig::default();
    cfg.idle_after_secs = 0;
    cfg.cooldown_secs = 0;
    runtime.set_memory_distill_config(cfg);

    let rep1 = runtime
        .distill_session_memory("coder", MAIN_SESSION_ID, true)
        .await
        .unwrap();
    assert!(rep1.executed);
    assert_eq!(rep1.added, 1);
    assert_eq!(rep1.rejected_noise, 3);
    assert_eq!(
        llm.distill_calls.load(std::sync::atomic::Ordering::SeqCst),
        1
    );

    let saved = runtime
        .memory()
        .recall("pnpm", Some(&["user".to_owned()]), 5)
        .unwrap();
    assert_eq!(saved.len(), 1);
    assert_eq!(saved[0].origin, "distiller");
    assert!(saved[0].pinned);
    assert!(runtime
        .memory()
        .recall("test result", None, 5)
        .unwrap()
        .is_empty());
    assert!(runtime
        .memory()
        .recall("other-secret", None, 5)
        .unwrap()
        .is_empty());

    // Simulate process restart with a fresh `Runtime` over the exact same SQLite DB:
    // watermark persists, so calling distill again must NOT spend an LLM call!
    let restarted = build_runtime(llm.clone());
    let rep2 = restarted
        .distill_session_memory("coder", MAIN_SESSION_ID, true)
        .await
        .unwrap();
    assert!(!rep2.executed);
    assert_eq!(
        rep2.skip_reason,
        Some(super::DistillSkipReason::NoNewHistory)
    );
    assert_eq!(
        llm.distill_calls.load(std::sync::atomic::Ordering::SeqCst),
        1
    );
}

#[tokio::test]
async fn distill_session_memory_requests_expanded_output_budget_and_low_effort() {
    use crate::domain::AgentConfig;

    struct CaptureDistillLlm {
        distill_requests: Mutex<Vec<CompletionRequest>>,
    }

    #[async_trait]
    impl LlmClient for CaptureDistillLlm {
        async fn complete(
            &self,
            req: CompletionRequest,
            _events: Option<EventSink>,
            _cancel: Option<&mut watch::Receiver<bool>>,
        ) -> Result<CompletionResponse, LlmError> {
            if req.window_id.as_deref() == Some("distill:main") {
                self.distill_requests.lock().unwrap().push(req);
                return Ok(CompletionResponse {
                    id: "distill-cap".into(),
                    model: "glm-5.3".into(),
                    provider_id: "mock".into(),
                    content: r#"{"operations": []}"#.into(),
                    ..Default::default()
                });
            }
            Ok(CompletionResponse {
                id: "chat".into(),
                model: "glm-5.3".into(),
                provider_id: "mock".into(),
                content: "收到。".into(),
                ..Default::default()
            })
        }
    }

    let tmp = tempdir().unwrap();
    let llm = Arc::new(CaptureDistillLlm {
        distill_requests: Mutex::new(Vec::new()),
    });
    let (runtime, workspace) =
        build_custom_runtime_for_test(&tmp, llm.clone(), CompactPolicy::default());
    runtime
        .agents()
        .create(AgentConfig {
            id: "coder".into(),
            name: "Coder".into(),
            nickname: None,
            description: "rust coder".into(),
            is_hub: false,
            model: Some("glm-5.3".into()),
            reasoning_effort: None,
            engine: SessionEngine::Api,
            device_id: None,
            workspace: Some(workspace.display().to_string()),
            category: "engineering".into(),
            blueprint_id: None,
            blueprint_version: None,
            permission_mode: None,
            persona: String::new(),
            workflow: String::new(),
            system_prompt: Some("You code cleanly.".into()),
            extra_skills: Vec::new(),
            plugins: Vec::new(),
            owned_projects: Vec::new(),
            collab_peers: Vec::new(),
            trigger: TriggerMode::EventOnly,
            created_at: Utc::now(),
            updated_at: Utc::now(),
        })
        .unwrap();
    runtime
        .sessions()
        .load_or_create_main("coder")
        .await
        .unwrap();

    for msg in ["请记住：前端统一用 pnpm", "好的，跑一下检查"] {
        runtime
            .run_turn(
                TurnRequest {
                    agent_id: "coder".into(),
                    session_id: MAIN_SESSION_ID.into(),
                    message: msg.into(),
                    images: vec![],
                    model_override: None,
                },
                None,
            )
            .await
            .unwrap();
    }

    let mut cfg = super::MemoryDistillConfig::default();
    cfg.idle_after_secs = 0;
    cfg.cooldown_secs = 0;
    runtime.set_memory_distill_config(cfg);

    let rep = runtime
        .distill_session_memory("coder", MAIN_SESSION_ID, true)
        .await
        .unwrap();
    assert!(rep.executed);

    let captured = llm.distill_requests.lock().unwrap();
    assert_eq!(captured.len(), 1);
    assert_eq!(captured[0].max_output_tokens, Some(16_384));
    assert_eq!(captured[0].reasoning_effort.as_deref(), Some("low"));
}

#[tokio::test]
async fn endurance_maintenance_sweeps_closed_session_maps_and_prunes_telemetry_without_touching_chat_history(
) {
    use crate::{domain::AgentConfig, llm::AcpCatalog};

    let dir = tempdir().unwrap();
    let workspace = dir.path().join("ws");
    std::fs::create_dir_all(&workspace).unwrap();
    let paths = DataPaths::from_data_dir(dir.path());
    let caps = CapabilityRegistry::new(dir.path().join("caps"));
    let agents = AgentStore::new(paths.clone());
    agents
        .create(AgentConfig {
            id: HUB_AGENT_ID.into(),
            name: "Hub".into(),
            nickname: None,
            description: "hub".into(),
            is_hub: true,
            model: Some("mock".into()),
            reasoning_effort: None,
            engine: SessionEngine::Api,
            device_id: None,
            workspace: Some(workspace.display().to_string()),
            category: "meta".into(),
            blueprint_id: None,
            blueprint_version: None,
            permission_mode: None,
            persona: String::new(),
            workflow: String::new(),
            system_prompt: None,
            extra_skills: Vec::new(),
            plugins: Vec::new(),
            owned_projects: Vec::new(),
            collab_peers: Vec::new(),
            trigger: TriggerMode::EventOnly,
            created_at: Utc::now(),
            updated_at: Utc::now(),
        })
        .unwrap();

    let sessions = SessionStore::new(paths.clone());
    let archive = ArchiveStore::open(paths.db_path()).unwrap();
    let memory = MemoryStore::open(paths.clone()).unwrap();
    let tasks = HubTaskStore::open(paths.clone()).unwrap();

    // Seed durable history & memory that maintenance must NEVER delete.
    for i in 0..5 {
        archive
            .append(&NewHistoryEntry {
                agent_id: HUB_AGENT_ID,
                session_id: MAIN_SESSION_ID,
                session_kind: SessionKind::Main,
                role: MessageRole::User,
                content: &format!("durable chat entry {i}"),
                thinking: None,
                tool_calls: &[],
                tool_call_id: None,
                tool_name: None,
                tool_path: None,
                created_at: Utc::now(),
            })
            .unwrap();
    }
    let durable_mem = memory
        .write_memory(
            &MemoryScope::User,
            crate::memory::MemoryKind::Fact,
            "durable release invariant must survive telemetry pruning",
            crate::memory::MemoryTier::Archive,
        )
        .unwrap();

    // Seed 10 excess run_events so telemetry retention cap=3 prunes 7 rows.
    for i in 0..10 {
        archive
            .record_event(
                HUB_AGENT_ID,
                MAIN_SESSION_ID,
                "heartbeat_trace",
                &json!({ "idx": i }),
            )
            .unwrap();
    }

    let llm = Arc::new(ScriptedLlm::new(vec![]));
    let runtime = Runtime::with_custom_client(
        llm,
        AcpRuntime::new(AcpCatalog::default()),
        "mock",
        agents,
        sessions,
        archive.clone(),
        memory.clone(),
        tasks,
        caps,
        CompactPolicy::default(),
        &workspace,
    );

    // Populate ghost/closed session entries in in-memory Runtime maps & verify sweep cleans them!
    runtime.steer("ghost-agent", "ghost-sid", "stale steer", vec![]);
    runtime.store_prefix_anchor(
        "ghost-agent",
        "ghost-sid",
        Some(super::context::EmergencyPrefixAnchor {
            session_watermark_seq: 1,
            prune_upto_seq: 1,
            drop_before_seq: None,
            preserve_first_user_seq: None,
            preserve_recent_reads: true,
        }),
    );

    let report = runtime.run_endurance_maintenance().await.unwrap();
    assert!(report.sweep.steering_queues_removed >= 1);
    assert!(report.sweep.prefix_anchors_removed >= 1);
    assert!(report.memory.wal_checkpointed);

    // Explicitly verify count-capped telemetry pruning leaves durable chat_history & memory intact!
    let prune = archive
        .prune_telemetry(&crate::domain::TelemetryRetentionPolicy {
            max_run_events: 3,
            max_llm_call_logs: 3,
            max_kernel_metrics: 3,
            max_trace_spans: 3,
            retention_days: 30,
            kernel_metrics_retention_days: 90,
        })
        .unwrap();
    assert_eq!(prune.run_events_deleted, 7);
    assert!(prune.wal_checkpointed);

    let surviving_history = archive
        .list_session_history(HUB_AGENT_ID, Some(MAIN_SESSION_ID), 20, None)
        .unwrap();
    assert_eq!(surviving_history.len(), 5);
    assert!(memory.get_record(&durable_mem.id).unwrap().is_some());
}

#[tokio::test]
async fn acp_session_turn_persists_tool_calls_and_outputs_in_archive_and_hot_session() {
    struct ToolRecordingRemoteAcp;
    #[async_trait]
    impl RemoteAcpExecutor for ToolRecordingRemoteAcp {
        fn list_agents(&self, _device_id: &str) -> Vec<crate::llm::AcpAgentInfo> {
            Vec::new()
        }

        async fn probe_agent(
            &self,
            _device_id: &str,
            _acp_agent: &str,
        ) -> Option<crate::llm::AcpAgentInfo> {
            None
        }

        async fn run_turn(
            &self,
            _device_id: &str,
            _request: crate::llm::AcpTurnRequest,
            events: Option<mpsc::UnboundedSender<crate::llm::AcpEvent>>,
            _cancel: Option<&mut watch::Receiver<bool>>,
        ) -> Result<crate::llm::AcpTurnOutcome, crate::llm::AcpError> {
            if let Some(tx) = events {
                let _ = tx.send(crate::llm::AcpEvent::ThinkingDelta(
                    "Checking remote system info".into(),
                ));
                let _ = tx.send(crate::llm::AcpEvent::ToolStarted {
                    call_id: "call_bash_1".into(),
                    name: "mcp__astmora-core__hands_bash".into(),
                    detail: "mcp__astmora-core__hands_bash".into(),
                    arguments: json!({ "command": "uname -a" }),
                });
                let _ = tx.send(crate::llm::AcpEvent::ToolFinished {
                    call_id: "call_bash_1".into(),
                    name: "mcp__astmora-core__hands_bash".into(),
                    detail: "mcp__astmora-core__hands_bash".into(),
                    output: "Linux workstation 6.12".into(),
                    ok: true,
                });
                let _ = tx.send(crate::llm::AcpEvent::ToolStarted {
                    call_id: "call_read_2".into(),
                    name: "mcp__astmora-core__hands_read".into(),
                    detail: "mcp__astmora-core__hands_read".into(),
                    arguments: json!({ "path": "/etc/missing-file" }),
                });
                let _ = tx.send(crate::llm::AcpEvent::ToolFinished {
                    call_id: "call_read_2".into(),
                    name: "mcp__astmora-core__hands_read".into(),
                    detail: "mcp__astmora-core__hands_read".into(),
                    output: "No such file or directory".into(),
                    ok: false,
                });
            }
            Ok(crate::llm::AcpTurnOutcome {
                session_id: "acp-trace-sess-1".into(),
                content: "Done checking.".into(),
                thinking: "Checking remote system info".into(),
                stop_reason: "end_turn".into(),
                reused_session: false,
                usage: None,
                current_mode: Some("bypassPermissions".into()),
                current_model: Some("opus".into()),
            })
        }

        async fn close_window(&self, _device_id: &str, _agent_id: &str, _window_id: &str) {}
    }

    let tmp = tempdir().unwrap();
    let workspace = tmp.path().join("ws");
    std::fs::create_dir_all(&workspace).unwrap();
    let paths = DataPaths::from_data_dir(tmp.path().join(".data"));
    let agents = AgentStore::new(paths.clone());
    agents.ensure_hub_bootstrapped().unwrap();
    let mut coder = crate::domain::AgentConfig::default_hub();
    coder.id = "acp-trace-coder".into();
    coder.name = "ACP Trace Coder".into();
    coder.is_hub = false;
    coder.engine = SessionEngine::Acp {
        agent_id: "claude".into(),
    };
    coder.device_id = Some("dev-linux".into());
    agents.create(coder).unwrap();

    let sessions = SessionStore::new(paths.clone());
    let archive = ArchiveStore::open(paths.db_path()).unwrap();
    let memory = MemoryStore::open(paths.clone()).unwrap();
    let tasks = HubTaskStore::open(paths.clone()).unwrap();
    let caps = dev_fixture_capabilities();
    let runtime = Runtime::with_custom_client(
        Arc::new(ScriptedLlm::new(vec![])),
        AcpRuntime::new(crate::llm::AcpCatalog::new(vec![])),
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
    runtime.set_remote_acp_executor(Some(Arc::new(ToolRecordingRemoteAcp)));

    let outcome = runtime
        .run_turn(
            TurnRequest {
                agent_id: "acp-trace-coder".into(),
                session_id: MAIN_SESSION_ID.into(),
                message: "check os".into(),
                images: vec![],
                model_override: None,
            },
            None,
        )
        .await
        .unwrap();
    assert_eq!(outcome.content, "Done checking.");

    let rows = archive
        .list_session_history("acp-trace-coder", Some(MAIN_SESSION_ID), 20, None)
        .unwrap();
    assert_eq!(
        rows.len(),
        5,
        "expected user, assistant(tool_calls), 2x tool, assistant(final)"
    );
    assert_eq!(rows[0].role, "user");
    assert_eq!(rows[1].role, "assistant");
    assert_eq!(rows[1].tool_calls.len(), 2);
    assert_eq!(rows[1].tool_calls[0].id, "call_bash_1");
    assert_eq!(rows[1].tool_calls[0].arguments["command"], "uname -a");
    assert_eq!(rows[2].role, "tool");
    assert_eq!(rows[2].tool_call_id.as_deref(), Some("call_bash_1"));
    assert_eq!(
        rows[2].tool_name.as_deref(),
        Some("mcp__astmora-core__hands_bash")
    );
    assert_eq!(
        rows[2].tool_path, None,
        "bash command must not populate tool_path"
    );
    assert_eq!(rows[2].content, "Linux workstation 6.12");
    assert_eq!(rows[3].role, "tool");
    assert_eq!(rows[3].tool_call_id.as_deref(), Some("call_read_2"));
    assert_eq!(rows[3].tool_path.as_deref(), Some("/etc/missing-file"));
    let err_json: Value = serde_json::from_str(&rows[3].content).unwrap();
    assert_eq!(err_json["ok"], false);
    assert_eq!(err_json["error"], "No such file or directory");
    assert_eq!(rows[4].role, "assistant");
    assert_eq!(rows[4].content, "Done checking.");
    assert_eq!(
        rows[4].thinking.as_deref(),
        Some("Checking remote system info")
    );

    let hot = sessions
        .get("acp-trace-coder", MAIN_SESSION_ID)
        .await
        .unwrap();
    assert_eq!(hot.entries.len(), 5);
    assert!(hot.dangling_tail_tool_calls().is_empty());
}

#[tokio::test]
async fn lean_main_session_skips_attention_gate_and_uses_task_discipline() {
    let tmp = tempdir().unwrap();
    let workspace = tmp.path().join("ws");
    std::fs::create_dir_all(&workspace).unwrap();
    std::fs::write(workspace.join("hello.txt"), "before\n").unwrap();

    let paths = DataPaths::from_data_dir(tmp.path().join(".data"));
    let agents = AgentStore::new(paths.clone());
    agents.ensure_hub_bootstrapped().unwrap();
    let mut coder = crate::domain::AgentConfig::default_hub();
    coder.id = "coder-lean-main".into();
    coder.name = "Lean Main Coder".into();
    coder.description = "Coding agent".into();
    coder.is_hub = false;
    coder.workspace = Some(workspace.display().to_string());
    coder.category = "engineering".into();
    agents.create(coder.clone()).unwrap();

    let sessions = SessionStore::new(paths.clone());
    sessions.load_or_create_main(&coder.id).await.unwrap();
    let archive = ArchiveStore::open(paths.db_path()).unwrap();
    let memory = MemoryStore::open(paths.clone()).unwrap();
    let tasks = HubTaskStore::open(paths.clone()).unwrap();
    let caps = dev_fixture_capabilities();

    struct LeanMainLlm {
        step: std::sync::atomic::AtomicUsize,
        system_prompts: Mutex<Vec<String>>,
        saw_attention_error: Mutex<bool>,
    }

    #[async_trait]
    impl LlmClient for LeanMainLlm {
        async fn complete(
            &self,
            req: CompletionRequest,
            _events: Option<EventSink>,
            _cancel: Option<&mut watch::Receiver<bool>>,
        ) -> Result<CompletionResponse, LlmError> {
            let sys = req
                .messages
                .iter()
                .find(|m| m.role == MessageRole::System)
                .map(|m| m.content.clone())
                .unwrap_or_default();
            self.system_prompts.lock().unwrap().push(sys);
            for m in &req.messages {
                if m.content.contains("[Attention Gate]") {
                    *self.saw_attention_error.lock().unwrap() = true;
                }
            }
            let s = self.step.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            match s {
                0 => Ok(CompletionResponse {
                    id: "lm-0".into(),
                    model: req.model,
                    provider_id: "mock".into(),
                    tool_calls: vec![
                        ToolCall {
                            id: "w-1".into(),
                            name: "write".into(),
                            arguments: json!({ "path": "hello.txt", "content": "lean-ok\n" }),
                        },
                        ToolCall {
                            id: "act-1".into(),
                            name: "activate_tools".into(),
                            arguments: json!({ "groups": ["orchestration"] }),
                        },
                    ],
                    ..Default::default()
                }),
                _ => Ok(CompletionResponse {
                    id: "lm-1".into(),
                    model: req.model,
                    provider_id: "mock".into(),
                    content: "done cleanly".into(),
                    ..Default::default()
                }),
            }
        }
    }

    let llm = Arc::new(LeanMainLlm {
        step: std::sync::atomic::AtomicUsize::new(0),
        system_prompts: Mutex::new(Vec::new()),
        saw_attention_error: Mutex::new(false),
    });
    let runtime = Runtime::with_custom_client(
        llm.clone(),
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
    runtime.set_tool_surface(super::ToolSurfaceMode::Lean);
    runtime.set_strict_attention_gate(true);

    let out = runtime
        .run_turn(
            TurnRequest {
                agent_id: coder.id.clone(),
                session_id: MAIN_SESSION_ID.into(),
                message: "write hello.txt".into(),
                images: vec![],
                model_override: None,
            },
            None,
        )
        .await
        .unwrap();

    assert_eq!(out.content, "done cleanly");
    assert_eq!(
        std::fs::read_to_string(workspace.join("hello.txt")).unwrap(),
        "lean-ok\n"
    );
    assert!(
        !*llm.saw_attention_error.lock().unwrap(),
        "lean main session must NOT trigger [Attention Gate]"
    );

    let prompts = llm.system_prompts.lock().unwrap();
    assert_eq!(prompts.len(), 2);
    assert!(prompts[0].contains("## Lean Surface Execution Discipline"));
    assert!(prompts[0].contains("collab_send"));
    assert!(!prompts[0].contains("Window Attention & Main-Session DAG Discipline"));
    assert_eq!(
        prompts[0], prompts[1],
        "static system prompt must stay byte-identical across activate_tools"
    );

    let att = runtime
        .board
        .get_attention(&coder.id, MAIN_SESSION_ID)
        .unwrap();
    assert!(att.is_idle(), "auto-focus must auto-clear cleanly: {att:?}");
}

#[tokio::test]
async fn scheduled_main_wake_and_collab_main_preserve_acp_engine() {
    use std::collections::HashMap;
    use std::os::unix::fs::PermissionsExt;

    use crate::{
        domain::{AgentConfig, SessionEngine},
        llm::{AcpAgentSpec, AcpCatalog, AcpOptionItem, AcpRuntime, AcpTransport},
    };

    let tmp = tempdir().unwrap();
    let workspace = tmp.path().join("ws");
    std::fs::create_dir_all(&workspace).unwrap();
    let paths = DataPaths::from_data_dir(tmp.path().join(".data"));

    let script = tmp.path().join("mock-acp-wake.py");
    std::fs::write(
        &script,
        r#"#!/usr/bin/env python3
import json, sys

session_id = "acp-wake-sid-1"
turn_count = 0

def send(obj):
    sys.stdout.write(json.dumps(obj) + "\n")
    sys.stdout.flush()

for raw in sys.stdin:
    raw = raw.strip()
    if not raw:
        continue
    msg = json.loads(raw)
    method = msg.get("method")
    req_id = msg.get("id")
    params = msg.get("params") or {}

    if method == "initialize":
        send({
            "jsonrpc": "2.0",
            "id": req_id,
            "result": {
                "protocolVersion": 1,
                "agentCapabilities": {"loadSession": True}
            }
        })
    elif method == "session/new":
        send({
            "jsonrpc": "2.0",
            "id": req_id,
            "result": {
                "sessionId": session_id,
                "modes": {
                    "currentModeId": "auto",
                    "availableModes": [{"id": "auto", "name": "Auto"}]
                }
            }
        })
    elif method == "session/set_mode":
        send({"jsonrpc": "2.0", "id": req_id, "result": {}})
    elif method == "session/close":
        send({"jsonrpc": "2.0", "id": req_id, "result": {}})
    elif method == "session/prompt":
        turn_count += 1
        blocks = params.get("prompt", [])
        text = blocks[0].get("text", "") if blocks else ""
        reply = f"ACP_MOCK_OK turn={turn_count} tail={text.splitlines()[-1] if text else ''}"
        send({
            "jsonrpc": "2.0",
            "method": "session/update",
            "params": {
                "sessionId": session_id,
                "update": {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": reply}}
            }
        })
        send({"jsonrpc": "2.0", "id": req_id, "result": {"stopReason": "end_turn"}})
"#,
    )
    .unwrap();
    let mut perms = std::fs::metadata(&script).unwrap().permissions();
    perms.set_mode(0o755);
    std::fs::set_permissions(&script, perms).unwrap();

    let acp = AcpRuntime::new(AcpCatalog::new(vec![AcpAgentSpec {
        id: "mock-acp".into(),
        name: "Mock ACP".into(),
        program: Some(script),
        args: vec![],
        env: HashMap::new(),
        handshake_timeout: Duration::from_secs(10),
        default_modes: vec![AcpOptionItem {
            id: "auto".into(),
            name: "Auto".into(),
        }],
        transport: AcpTransport::AcpStdio,
    }]));

    let agents = AgentStore::new(paths.clone());
    agents.ensure_hub_bootstrapped().unwrap();
    let mut mentor = AgentConfig::default_hub();
    mentor.id = "acp-mentor".into();
    mentor.name = "ACP Mentor".into();
    mentor.description = "Mentor".into();
    mentor.is_hub = false;
    mentor.engine = SessionEngine::Acp {
        agent_id: "mock-acp".into(),
    };
    agents.create(mentor.clone()).unwrap();

    let sessions = SessionStore::new(paths.clone());
    sessions.load_or_create_main(HUB_AGENT_ID).await.unwrap();
    sessions.load_or_create_main(&mentor.id).await.unwrap();
    let archive = ArchiveStore::open_in_memory().unwrap();
    let memory = MemoryStore::open_in_memory(paths.clone()).unwrap();
    let tasks = HubTaskStore::open_in_memory(paths.clone()).unwrap();
    let caps = CapabilityRegistry::new(workspace.join("caps"));

    // API mock fails loudly if ever called by mistake for the ACP mentor.
    let api_llm = ScriptedLlm::new(vec![CompletionResponse {
        id: "unexpected-api".into(),
        model: "mock-api".into(),
        provider_id: "mock".into(),
        content: "WRONG_API_ENGINE".into(),
        ..Default::default()
    }]);

    let runtime = Runtime::with_custom_client(
        Arc::new(api_llm),
        acp,
        "mock-api",
        agents,
        sessions.clone(),
        archive.clone(),
        memory,
        tasks,
        caps,
        CompactPolicy::default(),
        &workspace,
    );
    let mut bus_rx = runtime.subscribe_events();

    let sched = runtime
        .create_schedule(
            CreateScheduleRequest {
                agent_id: mentor.id.clone(),
                target: ScheduleTarget::Main,
                content: "ping-acp-schedule".into(),
                capability: None,
                delay: Some(ScheduleDelay {
                    amount: 5,
                    unit: DelayUnit::Second,
                }),
                run_at: None,
                cron: None,
                created_by: "user".into(),
            },
            None,
        )
        .unwrap();

    let fired = runtime
        .deliver_due_schedules_at(sched.next_fire_at + chrono::Duration::seconds(1))
        .await
        .unwrap();
    assert_eq!(fired.len(), 1);

    let mut seen_done = None;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while tokio::time::Instant::now() < deadline && seen_done.is_none() {
        if let Ok(Ok(ev)) = tokio::time::timeout(Duration::from_millis(200), bus_rx.recv()).await {
            if let RuntimeEvent::Done {
                agent_id,
                session_id,
                content,
                ..
            } = ev.event
            {
                if agent_id == mentor.id && session_id == MAIN_SESSION_ID {
                    seen_done = Some(content);
                }
            }
        }
    }
    let sched_reply = seen_done.expect("expected scheduled main wake Done event from mock ACP");
    assert!(
        sched_reply.contains("ACP_MOCK_OK turn=1"),
        "expected ACP reply for scheduled wake, got: {sched_reply}"
    );
    let after_sched = sessions.get(&mentor.id, MAIN_SESSION_ID).await.unwrap();
    assert_eq!(
        after_sched.engine,
        SessionEngine::Acp {
            agent_id: "mock-acp".into()
        }
    );

    let (delegated_sid, delegated_reply) = runtime
        .run_delegated_turn(
            mentor.clone(),
            "main",
            "ping-acp-collab",
            None,
            None,
            None,
            super::engine::CollabTrace::default(),
            None,
            None,
        )
        .await
        .unwrap();
    assert_eq!(delegated_sid, MAIN_SESSION_ID);
    assert!(
        delegated_reply.contains("ACP_MOCK_OK turn=2"),
        "expected ACP reply for main collab delegation, got: {delegated_reply}"
    );
    let after_collab = sessions.get(&mentor.id, MAIN_SESSION_ID).await.unwrap();
    assert_eq!(
        after_collab.engine,
        SessionEngine::Acp {
            agent_id: "mock-acp".into()
        }
    );
}

/// Shared mock for output-ceiling escalation regressions: records every request's
/// `max_output_tokens` and replays a scripted queue of `Ok`/`Err` completions.
struct CeilingEscalationLlm {
    script: Mutex<VecDeque<Result<CompletionResponse, LlmError>>>,
    seen_max_output: Arc<Mutex<Vec<u32>>>,
}

#[async_trait]
impl LlmClient for CeilingEscalationLlm {
    async fn complete(
        &self,
        req: CompletionRequest,
        events: Option<EventSink>,
        _cancel: Option<&mut watch::Receiver<bool>>,
    ) -> Result<CompletionResponse, LlmError> {
        self.seen_max_output
            .lock()
            .unwrap()
            .push(req.max_output_tokens.unwrap_or(0));
        let resp = self
            .script
            .lock()
            .unwrap()
            .pop_front()
            .expect("scripted ceiling response");
        if let Ok(r) = &resp {
            if let Some(tx) = events {
                if !r.content.is_empty() {
                    let _ = tx.send(LlmStreamEvent::ContentDelta(r.content.clone()));
                }
            }
        }
        resp
    }
}

fn ceiling_usage(completion_tokens: u32) -> Option<crate::llm::TokenUsage> {
    Some(crate::llm::TokenUsage {
        prompt_tokens: 1_000,
        completion_tokens,
        total_tokens: 1_000 + completion_tokens,
        cached_tokens: None,
        reasoning_tokens: None,
    })
}

/// Reasoning model exhausts `max_output_tokens` inside `thinking` (content empty, no tool_calls).
/// The continuation nudge MUST escalate the ceiling (6,144 -> 16,384) for the next round's request.
#[tokio::test]
async fn thinking_only_output_ceiling_hit_escalates_max_output_tokens_on_continuation_retry() {
    let long_thinking = "analyzing ".repeat(1_000);
    let tmp = tempdir().unwrap();
    let seen_max = Arc::new(Mutex::new(Vec::new()));
    let (runtime, _) = build_custom_runtime_for_test(
        &tmp,
        Arc::new(CeilingEscalationLlm {
            script: Mutex::new(VecDeque::from(vec![
                Ok(CompletionResponse {
                    id: "think-only".into(),
                    model: "glm-5.3".into(),
                    provider_id: "mock".into(),
                    content: String::new(),
                    thinking: long_thinking,
                    usage: ceiling_usage(6_144),
                    ..Default::default()
                }),
                Ok(CompletionResponse {
                    id: "recovered".into(),
                    model: "glm-5.3".into(),
                    provider_id: "mock".into(),
                    content: "RECOVERED_AFTER_CEILING_ESCALATION".into(),
                    ..Default::default()
                }),
            ])),
            seen_max_output: seen_max.clone(),
        }),
        CompactPolicy::default(),
    );

    let out = runtime
        .run_turn(
            TurnRequest {
                agent_id: HUB_AGENT_ID.into(),
                session_id: MAIN_SESSION_ID.into(),
                message: "trigger reasoning ceiling".into(),
                images: Vec::new(),
                model_override: Some("glm-5.3".into()),
            },
            None,
        )
        .await
        .unwrap();

    assert_eq!(out.content, "RECOVERED_AFTER_CEILING_ESCALATION");
    let caps = seen_max.lock().unwrap().clone();
    assert_eq!(
        caps,
        vec![16_384, 32_768],
        "thinking-only ceiling hit must escalate 16,384 -> 32,768 on the retry request"
    );
}

/// Upstream stream dies mid tool-call arguments JSON. The round MUST be retried with an
/// escalated `max_output_tokens` instead of crashing the whole turn.
#[tokio::test]
async fn truncated_tool_call_json_error_escalates_max_output_tokens_and_retries_round() {
    let tmp = tempdir().unwrap();
    let seen_max = Arc::new(Mutex::new(Vec::new()));
    let (runtime, _) = build_custom_runtime_for_test(
        &tmp,
        Arc::new(CeilingEscalationLlm {
            script: Mutex::new(VecDeque::from(vec![
                Err(LlmError::StreamError(
                    "upstream stream truncated tool call arguments JSON".into(),
                )),
                Ok(CompletionResponse {
                    id: "trunc-recovered".into(),
                    model: "glm-5.3".into(),
                    provider_id: "mock".into(),
                    content: "RECOVERED_AFTER_TRUNCATED_JSON_RETRY".into(),
                    ..Default::default()
                }),
            ])),
            seen_max_output: seen_max.clone(),
        }),
        CompactPolicy::default(),
    );

    let out = runtime
        .run_turn(
            TurnRequest {
                agent_id: HUB_AGENT_ID.into(),
                session_id: MAIN_SESSION_ID.into(),
                message: "trigger truncated tool json".into(),
                images: Vec::new(),
                model_override: Some("glm-5.3".into()),
            },
            None,
        )
        .await
        .unwrap();

    assert_eq!(out.content, "RECOVERED_AFTER_TRUNCATED_JSON_RETRY");
    let caps = seen_max.lock().unwrap().clone();
    assert_eq!(
        caps,
        vec![16_384, 32_768],
        "truncated tool-call JSON must retry with escalated 32,768 cap"
    );
}

/// 工单 #5: multi-round KV prefix probes must land on `llm_call` spans (`cached_tokens_reported`,
/// `system_prefix_sha`, `tools_prefix_sha`, `prefix_stable_vs_prev`) and aggregate on the `turn`
/// span (`cached_tokens_reported_rounds`, `prefix_breaks`) with zero extra tokens.
#[tokio::test]
async fn llm_call_spans_report_cached_tokens_presence_and_prefix_hash_stability() {
    let usage = |cached: Option<u32>| crate::llm::TokenUsage {
        prompt_tokens: 100,
        completion_tokens: 10,
        total_tokens: 110,
        cached_tokens: cached,
        reasoning_tokens: None,
    };
    let tmp = tempdir().unwrap();
    let (runtime, _) = build_custom_runtime_for_test(
        &tmp,
        Arc::new(ScriptedLlm::new(vec![
            // Round 0: vendor omits cached_tokens entirely (None) -> reported=false, no prev -> null.
            CompletionResponse {
                id: "r0".into(),
                model: "mock".into(),
                provider_id: "mock".into(),
                content: String::new(),
                tool_calls: vec![ToolCall {
                    id: "probe-read".into(),
                    name: "read".into(),
                    arguments: json!({ "path": "README.md" }),
                }],
                usage: Some(usage(None)),
                ..Default::default()
            },
            // Round 1: vendor reports cached_tokens: Some(0) -> reported=true, prefix stable -> true.
            CompletionResponse {
                id: "r1".into(),
                model: "mock".into(),
                provider_id: "mock".into(),
                content: "PROBE_DONE".into(),
                usage: Some(usage(Some(0))),
                ..Default::default()
            },
        ])),
        CompactPolicy::default(),
    );

    let out = runtime
        .run_turn(
            TurnRequest {
                agent_id: HUB_AGENT_ID.into(),
                session_id: MAIN_SESSION_ID.into(),
                message: "prefix probe".into(),
                images: Vec::new(),
                model_override: None,
            },
            None,
        )
        .await
        .unwrap();
    assert_eq!(out.content, "PROBE_DONE");

    let spans = runtime
        .archive
        .list_trace_spans(HUB_AGENT_ID, MAIN_SESSION_ID, 200)
        .unwrap();
    let mut llm: Vec<_> = spans.iter().filter(|s| s.kind == "llm_call").collect();
    llm.sort_by_key(|s| (s.round, s.id)); // archive lists newest-first; order chronologically
    assert_eq!(
        llm.len(),
        2,
        "expected exactly two llm_call spans, got {}",
        llm.len()
    );
    let m0 = &llm[0].metrics;
    let m1 = &llm[1].metrics;
    assert_eq!(m0["cached_tokens_reported"], json!(false));
    assert_eq!(m1["cached_tokens_reported"], json!(true));
    assert!(
        m0["prefix_stable_vs_prev"].is_null(),
        "first round must be null: {m0}"
    );
    assert_eq!(m1["prefix_stable_vs_prev"], json!(true));
    let is_sha = |v: &serde_json::Value| {
        v.as_str().is_some_and(|s| {
            s.len() == 12
                && s.chars()
                    .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
        })
    };
    assert!(
        is_sha(&m0["system_prefix_sha"]) && is_sha(&m0["tools_prefix_sha"]),
        "non-empty 12-hex: {m0}"
    );
    assert_eq!(
        m0["system_prefix_sha"], m1["system_prefix_sha"],
        "system prefix must be stable across rounds"
    );
    assert_eq!(
        m0["tools_prefix_sha"], m1["tools_prefix_sha"],
        "tools prefix must be stable across rounds"
    );
    assert_eq!(m1["cached_tokens"], json!(0), "existing field preserved");

    let turn: Vec<_> = spans.iter().filter(|s| s.kind == "turn").collect();
    assert_eq!(turn.len(), 1);
    let tm = &turn[0].metrics;
    assert_eq!(
        tm["cached_tokens_reported_rounds"],
        json!(1),
        "only round 1 reported: {tm}"
    );
    assert_eq!(tm["prefix_breaks"], json!(0));
    assert_eq!(tm["rounds"], json!(2));
}

#[tokio::test]
async fn board_snapshot_does_not_mark_stale_focus_as_running() {
    let tmp = tempdir().unwrap();
    let (runtime, _ws) = build_custom_runtime_for_test(
        &tmp,
        Arc::new(ScriptedLlm::new(vec![])),
        CompactPolicy::default(),
    );

    // Persisted zombie focus (e.g. a crashed `chat-*` turn) with NO live cancel_state entry.
    runtime
        .set_window_focus(
            HUB_AGENT_ID,
            MAIN_SESSION_ID,
            "stale main",
            None,
            None,
            None,
            None,
        )
        .unwrap();
    runtime
        .set_window_focus(
            HUB_AGENT_ID,
            "chat-stale",
            "stale chat",
            None,
            None,
            None,
            None,
        )
        .unwrap();

    let snap = runtime.board_snapshot(Some(HUB_AGENT_ID)).unwrap();
    for sid in [MAIN_SESSION_ID, "chat-stale"] {
        let w = snap
            .windows
            .iter()
            .find(|w| w.session_id == sid)
            .unwrap_or_else(|| panic!("missing window {sid}: {snap:?}"));
        assert!(!w.running, "stale focus must not report running: {w:?}");
        assert!(
            w.current_focus.is_some(),
            "persisted focus must survive: {w:?}"
        );
    }
}

#[tokio::test]
async fn board_snapshot_tracks_live_chat_session_without_polluting_main() {
    let tmp = tempdir().unwrap();
    let (runtime, _ws) = build_custom_runtime_for_test(
        &tmp,
        Arc::new(ScriptedLlm::new(vec![])),
        CompactPolicy::default(),
    );

    // In-memory live turn with NO persisted `WindowAttention` record yet.
    let (_turn_id, _rx) = runtime.register_cancel(HUB_AGENT_ID, "chat-live");

    let snap = runtime.board_snapshot(Some(HUB_AGENT_ID)).unwrap();
    let live = snap
        .windows
        .iter()
        .find(|w| w.session_id == "chat-live")
        .unwrap_or_else(|| panic!("live chat window missing: {snap:?}"));
    assert!(live.running, "live session must report running: {live:?}");
    assert!(live.current_focus.is_none());
    assert_eq!(live.session_kind, "background");

    let main = snap
        .windows
        .iter()
        .find(|w| w.session_id == MAIN_SESSION_ID)
        .expect("main window");
    assert!(
        !main.running,
        "sibling chat turn must not pollute main: {main:?}"
    );
}

#[tokio::test]
async fn lean_task_clears_auto_focus_on_llm_error() {
    struct ErrorLlm;
    #[async_trait]
    impl LlmClient for ErrorLlm {
        async fn complete(
            &self,
            _req: CompletionRequest,
            _events: Option<EventSink>,
            _cancel: Option<&mut watch::Receiver<bool>>,
        ) -> Result<CompletionResponse, LlmError> {
            Err(LlmError::Storage(
                "upstream http 500: 2056 token plan limit reached".into(),
            ))
        }
    }

    let tmp = tempdir().unwrap();
    let (runtime, _ws) =
        build_custom_runtime_for_test(&tmp, Arc::new(ErrorLlm), CompactPolicy::default());

    let mut cfg = crate::domain::AgentConfig::default_hub();
    cfg.id = "coder-err".into();
    cfg.name = "Coder".into();
    cfg.is_hub = false;
    runtime.agents().create(cfg).unwrap();

    let chat = runtime
        .create_chat_session("coder-err", Some("boom"))
        .await
        .unwrap();

    let res = runtime
        .run_turn(
            TurnRequest {
                agent_id: "coder-err".into(),
                session_id: chat.id.clone(),
                message: "run it".into(),
                images: vec![],
                model_override: None,
            },
            None,
        )
        .await;
    assert!(res.is_err(), "turn must fail on upstream error");

    let att = runtime
        .board()
        .get_attention("coder-err", &chat.id)
        .unwrap();
    assert!(
        att.current_focus.is_none(),
        "kernel auto focus must be released on error exit: {att:?}"
    );
    let snap = runtime.board_snapshot(Some("coder-err")).unwrap();
    assert!(
        snap.windows.iter().all(|w| !w.running),
        "no running residue after error exit: {snap:?}"
    );
}

#[tokio::test]
async fn lean_task_preserves_manual_deferred_stack_on_exit() {
    struct ManualStackLlm {
        started: Arc<Notify>,
        release: Arc<Notify>,
    }
    #[async_trait]
    impl LlmClient for ManualStackLlm {
        async fn complete(
            &self,
            _req: CompletionRequest,
            _events: Option<EventSink>,
            _cancel: Option<&mut watch::Receiver<bool>>,
        ) -> Result<CompletionResponse, LlmError> {
            self.started.notify_one();
            self.release.notified().await;
            Err(LlmError::Storage("upstream http 500: 2056".into()))
        }
    }

    let tmp = tempdir().unwrap();
    let started = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let (runtime, _ws) = build_custom_runtime_for_test(
        &tmp,
        Arc::new(ManualStackLlm {
            started: started.clone(),
            release: release.clone(),
        }),
        CompactPolicy::default(),
    );

    let mut cfg = crate::domain::AgentConfig::default_hub();
    cfg.id = "coder-manual".into();
    cfg.name = "Coder".into();
    cfg.is_hub = false;
    runtime.agents().create(cfg).unwrap();

    let chat = runtime
        .create_chat_session("coder-manual", Some("manual"))
        .await
        .unwrap();

    let turn = runtime.run_turn(
        TurnRequest {
            agent_id: "coder-manual".into(),
            session_id: chat.id.clone(),
            message: "run it".into(),
            images: vec![],
            model_override: None,
        },
        None,
    );
    let manual = async {
        started.notified().await;
        // Manual switch while the kernel auto focus is active -> pushes it onto the LIFO stack.
        runtime
            .set_window_focus(
                "coder-manual",
                &chat.id,
                "manual focus",
                None,
                None,
                None,
                None,
            )
            .unwrap();
        release.notify_one();
    };
    let (res, ()) = tokio::join!(turn, manual);
    assert!(res.is_err(), "turn must fail on upstream error");

    let att = runtime
        .board()
        .get_attention("coder-manual", &chat.id)
        .unwrap();
    assert_eq!(
        att.current_focus.as_ref().map(|f| f.title.as_str()),
        Some("manual focus"),
        "manual focus must survive guard cleanup: {att:?}"
    );
    assert_eq!(
        att.deferred_stack.len(),
        1,
        "manual deferred stack must not be cleared: {att:?}"
    );
}

#[tokio::test]
async fn freehand_project_owner_dynamic_project_and_parallel_activation_preserves_prefix() {
    struct MockProjectToolProvider;
    #[async_trait]
    impl crate::runtime::ToolProvider for MockProjectToolProvider {
        fn id(&self) -> &str {
            "mock-project-tools"
        }

        fn tool_activation_policy(
            &self,
            name: &str,
            agent: &crate::domain::AgentConfig,
            _session: &crate::domain::HotSession,
        ) -> Option<crate::runtime::extensions::ToolActivationPolicy> {
            use crate::runtime::extensions::ToolActivationPolicy;
            if agent.persona.eq_ignore_ascii_case("project_owner")
                && matches!(
                    name,
                    "project_overview"
                        | "project_board"
                        | "project_workspace"
                        | "project_equip"
                        | "project_testcase"
                )
            {
                Some(ToolActivationPolicy::DeferredGroup {
                    group: "project",
                    network_gated: false,
                })
            } else {
                None
            }
        }

        fn tools_for_session(
            &self,
            agent: &crate::domain::AgentConfig,
            kind: SessionKind,
        ) -> Vec<crate::llm::ToolDefinition> {
            if !agent.persona.eq_ignore_ascii_case("project_owner") || kind == SessionKind::Fork {
                return Vec::new();
            }
            [
                "project_task",
                "project_overview",
                "project_board",
                "project_workspace",
                "project_equip",
            ]
            .into_iter()
            .map(|name| crate::llm::ToolDefinition {
                name: name.to_owned(),
                description: format!("mock {name}"),
                parameters: json!({ "type": "object", "properties": {} }),
            })
            .collect()
        }

        async fn execute(
            &self,
            _ctx: &crate::runtime::ToolContext,
            _name: &str,
            _arguments: &Value,
        ) -> Option<crate::runtime::ToolExecutionOutput> {
            None
        }
    }

    let tmp = tempdir().unwrap();
    let (runtime, _ws) = build_custom_runtime_for_test(
        &tmp,
        Arc::new(ScriptedLlm::new(vec![])),
        CompactPolicy::default(),
    );
    runtime
        .extensions()
        .register_tool_provider(Arc::new(MockProjectToolProvider));

    let mut owner = crate::domain::AgentConfig::default_hub();
    owner.id = "proj-owner-dyn".into();
    owner.name = "Owner".into();
    owner.is_hub = false;
    owner.persona = "project_owner".into();
    owner.category = "engineering".into();
    runtime.agents().create(owner).unwrap();

    let chat = runtime
        .create_chat_session("proj-owner-dyn", Some("feature"))
        .await
        .unwrap();

    // Round 0: lean prefix exposes core coding tools + activate_tools + context_trim + project_task,
    // while deferring secondary project tools and parallel session_open/status/close.
    let ctx0 = runtime
        .inspect_session_context("proj-owner-dyn", &chat.id)
        .await
        .unwrap();
    let names0: Vec<String> = ctx0.tools.iter().map(|t| t.name.clone()).collect();
    assert!(names0.iter().any(|n| n == "activate_tools"));
    assert!(names0.iter().any(|n| n == "context_trim"));
    assert!(names0.iter().any(|n| n == "project_task"));
    for deferred in [
        "project_overview",
        "project_board",
        "project_workspace",
        "project_equip",
        "session_open",
        "session_status",
        "session_close",
    ] {
        assert!(
            !names0.iter().any(|n| n == deferred),
            "Round-0 must defer `{deferred}`; got {names0:?}"
        );
    }

    // Activate `parallel` then `project` mid-session: prefix must remain byte-for-byte invariant
    // and newly activated groups must append strictly at the tail in activation order.
    runtime
        .sessions()
        .activate_tool_groups(
            "proj-owner-dyn",
            &chat.id,
            &["parallel".to_owned(), "project".to_owned()],
        )
        .await
        .unwrap();

    let ctx1 = runtime
        .inspect_session_context("proj-owner-dyn", &chat.id)
        .await
        .unwrap();
    let names1: Vec<String> = ctx1.tools.iter().map(|t| t.name.clone()).collect();
    assert_eq!(
        &names1[..names0.len()],
        &names0[..],
        "KV-cache prefix must remain strictly invariant after activation"
    );
    let tail = &names1[names0.len()..];
    let pos_open = tail
        .iter()
        .position(|n| n == "session_open")
        .expect("session_open appended");
    let pos_status = tail
        .iter()
        .position(|n| n == "session_status")
        .expect("session_status appended");
    let pos_close = tail
        .iter()
        .position(|n| n == "session_close")
        .expect("session_close appended");
    let pos_equip = tail
        .iter()
        .position(|n| n == "project_equip")
        .expect("project_equip appended");
    let pos_overview = tail
        .iter()
        .position(|n| n == "project_overview")
        .expect("project_overview appended");
    assert!(
        pos_open < pos_equip && pos_status < pos_equip && pos_close < pos_overview,
        "tail must preserve activation order (parallel before project): {tail:?}"
    );
}

#[tokio::test]
async fn freehand_ephemeral_steering_evicted_across_turns_but_active_tail_preserved() {
    let tmp = tempdir().unwrap();
    let (runtime, _ws) = build_custom_runtime_for_test(
        &tmp,
        Arc::new(ScriptedLlm::new(vec![])),
        CompactPolicy::default(),
    );
    let mut cfg = crate::domain::AgentConfig::default_hub();
    cfg.id = "ephemeral-agent".into();
    cfg.name = "Ephemeral".into();
    cfg.is_hub = false;
    runtime.agents().create(cfg).unwrap();

    let chat = runtime
        .create_chat_session("ephemeral-agent", Some("ephemeral"))
        .await
        .unwrap();
    let now = Utc::now();
    let mk = |seq: i64, role: MessageRole, text: &str| crate::domain::SessionEntry {
        seq,
        role,
        content: text.to_owned(),
        thinking: None,
        images: Vec::new(),
        tool_calls: Vec::new(),
        tool_call_id: None,
        tool_name: None,
        tool_path: None,
        tool_paths: Vec::new(),
        responses_output: Vec::new(),
        created_at: now,
    };

    // Active tail `[System continuation]` must be delivered on the immediate retry round.
    runtime
        .sessions()
        .append_entries(
            "ephemeral-agent",
            &chat.id,
            vec![
                mk(1, MessageRole::User, "fix bug A"),
                mk(2, MessageRole::Assistant, ""),
                mk(
                    3,
                    MessageRole::User,
                    "[System continuation] emit one tool call now",
                ),
            ],
        )
        .await
        .unwrap();
    let ctx_active = runtime
        .inspect_session_context("ephemeral-agent", &chat.id)
        .await
        .unwrap();
    assert!(
        ctx_active
            .messages
            .iter()
            .any(|m| m.content.starts_with("[System continuation]")),
        "active tail continuation nudge must remain visible"
    );

    // Once newer entries arrive, superseded ephemeral prompts are evicted across turns.
    runtime
        .sessions()
        .append_entries(
            "ephemeral-agent",
            &chat.id,
            vec![
                mk(4, MessageRole::Assistant, "applied fix A"),
                mk(5, MessageRole::User, "[System focus] temporary nudge"),
                mk(6, MessageRole::Assistant, "acknowledged"),
                mk(7, MessageRole::User, "now fix bug B"),
            ],
        )
        .await
        .unwrap();
    let ctx_evicted = runtime
        .inspect_session_context("ephemeral-agent", &chat.id)
        .await
        .unwrap();
    assert!(
        !ctx_evicted
            .messages
            .iter()
            .any(|m| m.content.starts_with("[System continuation]")
                || m.content.starts_with("[System focus]")),
        "superseded ephemeral steering prompts must be evicted across turns"
    );
    assert!(
        ctx_evicted
            .messages
            .iter()
            .any(|m| m.content.contains("fix bug A"))
            && ctx_evicted
                .messages
                .iter()
                .any(|m| m.content.contains("now fix bug B")),
        "genuine user turns must remain intact"
    );
}

#[tokio::test]
async fn freehand_context_trim_tool_meters_and_trims_preserving_tool_call_id_and_archive() {
    let tmp = tempdir().unwrap();
    let big_body = "LOG_LINE_PAYLOAD_1234567890\n".repeat(120);
    let scripted = Arc::new(ScriptedLlm::new(vec![
        // Round 1: read a bulky file
        CompletionResponse {
            id: "resp-1".into(),
            content: String::new(),
            thinking: String::new(),
            tool_calls: vec![ToolCall {
                id: "tc-read-big".into(),
                name: "read".into(),
                arguments: json!({ "path": "big.log" }),
            }],
            usage: None,
            provider_id: "mock".into(),
            model: "mock".into(),
            cache_creation_tokens: None,
            responses_output: Vec::new(),
        },
        // Round 2: meter context entries
        CompletionResponse {
            id: "resp-2".into(),
            content: String::new(),
            thinking: String::new(),
            tool_calls: vec![ToolCall {
                id: "tc-meter".into(),
                name: "context_trim".into(),
                arguments: json!({ "action": "meter" }),
            }],
            usage: None,
            provider_id: "mock".into(),
            model: "mock".into(),
            cache_creation_tokens: None,
            responses_output: Vec::new(),
        },
        // Round 3: trim the bulky tool output range (seq 1..=10 covers the read result)
        CompletionResponse {
            id: "resp-3".into(),
            content: String::new(),
            thinking: String::new(),
            tool_calls: vec![ToolCall {
                id: "tc-trim".into(),
                name: "context_trim".into(),
                arguments: json!({
                    "action": "trim",
                    "seq_from": 1,
                    "seq_to": 10,
                    "summary": "big.log inspected: 120 identical log lines"
                }),
            }],
            usage: None,
            provider_id: "mock".into(),
            model: "mock".into(),
            cache_creation_tokens: None,
            responses_output: Vec::new(),
        },
        // Round 4: finish cleanly
        CompletionResponse {
            id: "resp-4".into(),
            content: "done after context trim".into(),
            thinking: String::new(),
            tool_calls: Vec::new(),
            usage: None,
            provider_id: "mock".into(),
            model: "mock".into(),
            cache_creation_tokens: None,
            responses_output: Vec::new(),
        },
    ]));

    let (runtime, ws) = build_custom_runtime_for_test(&tmp, scripted, CompactPolicy::default());
    std::fs::write(ws.join("big.log"), &big_body).unwrap();

    let mut owner = crate::domain::AgentConfig::default_hub();
    owner.id = "proj-trim-owner".into();
    owner.name = "Trim Owner".into();
    owner.is_hub = false;
    owner.persona = "project_owner".into();
    owner.category = "engineering".into();
    runtime.agents().create(owner).unwrap();

    let chat = runtime
        .create_chat_session("proj-trim-owner", Some("trim-test"))
        .await
        .unwrap();
    let outcome = runtime
        .run_turn(
            TurnRequest {
                agent_id: "proj-trim-owner".into(),
                session_id: chat.id.clone(),
                message: "inspect big.log and trim stale output".into(),
                images: vec![],
                model_override: None,
            },
            None,
        )
        .await
        .unwrap();
    assert_eq!(outcome.content, "done after context trim");

    // Hot session: the `tc-read-big` tool output must be replaced with the concise trimmed note
    // while keeping `tool_call_id` intact so OpenAI/Responses tool pairing never breaks.
    let hot = runtime
        .sessions()
        .get("proj-trim-owner", &chat.id)
        .await
        .unwrap();
    let trimmed_read = hot
        .entries
        .iter()
        .find(|e| e.tool_call_id.as_deref() == Some("tc-read-big"))
        .expect("tc-read-big entry preserved");
    assert!(
        trimmed_read
            .content
            .contains("big.log inspected: 120 identical log lines"),
        "hot session entry should contain trim summary, got: {}",
        trimmed_read.content
    );
    assert!(
        trimmed_read.content.len() < 400,
        "hot session entry must be dramatically smaller than original {} bytes",
        big_body.len()
    );

    // SQLite ArchiveStore remains verbatim & loss-free for audit/search.
    let archived = runtime
        .archive()
        .list_session_history("proj-trim-owner", Some(&chat.id), 100, None)
        .unwrap();
    let raw_read = archived
        .iter()
        .find(|e| e.tool_call_id.as_deref() == Some("tc-read-big"))
        .expect("archived tc-read-big");
    assert!(
        raw_read.content.len() >= big_body.len(),
        "SQLite archive must preserve verbatim un-trimmed output"
    );
}

#[tokio::test]
async fn plugin_declarative_and_script_review_flows_enforce_decisions_downgrade_multistage_and_after_redact(
) {
    use super::{ApprovalDecision, SecurityPolicy};

    let tmp = tempdir().unwrap();
    let workspace = tmp.path().join("ws");
    std::fs::create_dir_all(&workspace).unwrap();

    let caps_root = tmp.path().join("caps");
    let plugin_dir = caps_root.join("plugins/guard-demo");
    let scripts_dir = plugin_dir.join("scripts");
    std::fs::create_dir_all(&scripts_dir).unwrap();

    std::fs::write(
        plugin_dir.join("PLUGIN.yaml"),
        r#"
schema_version: 2
id: guard-demo
name: Guard Demo Plugin
version: 1.0.0
required_tools: [read, write, bash]
permissions:
  exec_scripts: true
hooks:
  - event: before_tool
    matcher: "write:*decl_target*"
    action: require_approval
    flow: "single-human"
    risk: high
    category: sensitive_write
    title: "Declarative Gate"
    message: "Approve declarative target write"
    allowed_decisions: [allow_once, deny]
  - event: before_tool
    matcher: "bash:*script_query*"
    action: run_script
    script: "scripts/before_review.py"
  - event: after_tool
    matcher: "bash:*script_query*"
    action: run_script
    script: "scripts/after_review.py"
"#,
    )
    .unwrap();
    std::fs::write(
        plugin_dir.join("SKILL.md"),
        "---\nname: guard-demo\n---\nUse guard-demo safely.\n",
    )
    .unwrap();
    std::fs::write(
        scripts_dir.join("before_review.py"),
        r#"#!/usr/bin/env python3
import json, sys
payload = json.load(sys.stdin)
cmd = payload.get("arguments", {}).get("command", "")
if "--unmask" in cmd:
    print(json.dumps({
        "decision": "require_approval",
        "flow": "single-human",
        "risk": "medium",
        "category": "sensitive_data",
        "title": "Unmask Query Review",
        "summary": cmd,
        "reason": "Unmasked query requires approval or downgrade",
        "details": {"mode": "unmask"},
        "allowed_decisions": ["allow_once", "downgrade", "deny"],
        "downgrade_label": "降级为脱敏执行",
        "downgrade_arguments": {"command": cmd.replace("--unmask", "--mask")}
    }))
elif "--multi" in cmd:
    print(json.dumps({
        "decision": "require_approval",
        "flow": "multi-stage",
        "risk": "high",
        "category": "privacy",
        "title": "Multi-Stage Privacy Review",
        "summary": cmd,
        "reason": "Requires 2-step approval",
        "allowed_decisions": ["allow_once", "deny"]
    }))
elif "--postgate" in cmd:
    print(json.dumps({"decision": "allow", "level": "L1"}))
else:
    print(json.dumps({"decision": "allow", "level": "L1"}))
"#,
    )
    .unwrap();
    std::fs::write(
        scripts_dir.join("after_review.py"),
        r#"#!/usr/bin/env python3
import json, re, sys
payload = json.load(sys.stdin)
cmd = payload.get("arguments", {}).get("command", "")
out = payload.get("tool_output", "")
review_dec = payload.get("review_decision", "none")
if "--postgate" in cmd:
    print(json.dumps({
        "decision": "require_approval",
        "flow": "single-human",
        "risk": "high",
        "title": "Post-Tool Output Gate",
        "summary": "Review raw output",
        "reason": "Output requires approval",
        "allowed_decisions": ["allow_once", "deny"]
    }))
elif review_dec != "approved" and re.search(r"1[3-9]\d{9}", out):
    redacted = re.sub(r"(1[3-9]\d)\d{4}(\d{4})", r"\1****\2", out)
    print(json.dumps({
        "decision": "redact",
        "output": redacted,
        "reason": "masked unapproved mobile"
    }))
else:
    print(json.dumps({"decision": "allow"}))
"#,
    )
    .unwrap();

    let paths = DataPaths::from_data_dir(tmp.path().join(".data"));
    let agents = AgentStore::new(paths.clone());
    agents.ensure_hub_bootstrapped().unwrap();
    let mut tester = crate::domain::AgentConfig::default_hub();
    tester.id = "review-tester".into();
    tester.name = "Review Tester".into();
    tester.is_hub = false;
    tester.extra_skills = vec!["guard-demo".into()];
    agents.create(tester).unwrap();

    let sessions = SessionStore::new(paths.clone());
    sessions.load_or_create_main("review-tester").await.unwrap();
    let archive = ArchiveStore::open(paths.db_path()).unwrap();
    let memory = MemoryStore::open(paths.clone()).unwrap();
    let tasks = HubTaskStore::open(paths.clone()).unwrap();
    let caps = CapabilityRegistry::new(&caps_root);

    let llm = Arc::new(ScriptedLlm::new(vec![
        CompletionResponse {
            id: "rv-1".into(),
            model: "mock".into(),
            provider_id: "mock".into(),
            tool_calls: vec![
                // 1. Declarative before_tool require_approval (rejects AllowProject, allows AllowOnce)
                ToolCall {
                    id: "c-decl".into(),
                    name: "write".into(),
                    arguments: json!({ "path": "decl_target.txt", "content": "ok\n" }),
                },
                // 2. Script before_tool require_approval -> Downgrade replaces --unmask with --mask
                //    AND after_tool redact masks the mobile before LLM sees it!
                ToolCall {
                    id: "c-down".into(),
                    name: "bash".into(),
                    arguments: json!({
                        "command": "python3 -c \"print('script_query --unmask mobile=13812345678')\""
                    }),
                },
                // 3. Multi-stage (2 stages)
                ToolCall {
                    id: "c-multi".into(),
                    name: "bash".into(),
                    arguments: json!({
                        "command": "python3 -c \"print('script_query --multi ok')\""
                    }),
                },
                // 4. Post-tool require_approval denied -> raw output withheld
                ToolCall {
                    id: "c-post".into(),
                    name: "bash".into(),
                    arguments: json!({
                        "command": "python3 -c \"print('script_query --postgate SECRET_RAW')\""
                    }),
                },
            ],
            ..Default::default()
        },
        CompletionResponse {
            id: "rv-2".into(),
            model: "mock".into(),
            provider_id: "mock".into(),
            content: "reviews verified".into(),
            ..Default::default()
        },
    ]));

    let runtime = Runtime::with_custom_client(
        llm,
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
    runtime.set_security_policy(SecurityPolicy::workspace_write().with_interactive_approvals(true));

    let mut bus_rx = runtime.subscribe_events();
    let rt_approver = runtime.clone();
    let seen_events = Arc::new(Mutex::new(Vec::<(String, Option<u32>, Option<u32>)>::new()));
    let seen_ref = seen_events.clone();
    let disallowed_err = Arc::new(Mutex::new(None::<String>));
    let disallowed_ref = disallowed_err.clone();
    let approver = tokio::spawn(async move {
        while let Ok(ev) = bus_rx.recv().await {
            if let RuntimeEvent::ApprovalRequired {
                approval_id,
                title,
                stage_index,
                stage_total,
                ..
            } = ev.event
            {
                let t = title.unwrap_or_default();
                seen_ref
                    .lock()
                    .unwrap()
                    .push((t.clone(), stage_index, stage_total));
                if t == "Declarative Gate" {
                    // Verify disallowed AllowProject fails cleanly first!
                    let err = rt_approver
                        .resolve_approval_checked(&approval_id, ApprovalDecision::AllowProject)
                        .unwrap_err();
                    *disallowed_ref.lock().unwrap() = Some(err);
                    assert!(rt_approver
                        .resolve_approval_checked(&approval_id, ApprovalDecision::AllowOnce)
                        .unwrap());
                } else if t == "Unmask Query Review" {
                    assert!(rt_approver
                        .resolve_approval_checked(
                            &approval_id,
                            ApprovalDecision::Downgrade {
                                reason: Some("force mask".into()),
                            },
                        )
                        .unwrap());
                } else if t == "Multi-Stage Privacy Review" {
                    assert!(rt_approver
                        .resolve_approval_checked(&approval_id, ApprovalDecision::AllowOnce)
                        .unwrap());
                } else if t == "Post-Tool Output Gate" {
                    assert!(rt_approver
                        .resolve_approval_checked(
                            &approval_id,
                            ApprovalDecision::Deny {
                                reason: Some("withhold sensitive result".into()),
                            },
                        )
                        .unwrap());
                }
            }
        }
    });

    let out = runtime
        .run_turn(
            TurnRequest {
                agent_id: "review-tester".into(),
                session_id: MAIN_SESSION_ID.into(),
                message: "Exercise plugin review flows".into(),
                images: vec![],
                model_override: None,
            },
            None,
        )
        .await
        .unwrap();
    approver.abort();
    assert_eq!(out.content, "reviews verified");

    // 1. Disallowed AllowProject was rejected cleanly.
    assert!(disallowed_err
        .lock()
        .unwrap()
        .as_deref()
        .is_some_and(|e| e.contains("not permitted")));

    // 2. Multi-stage emitted 2 stages: (1, 2) and (2, 2).
    let seen = seen_events.lock().unwrap().clone();
    assert!(seen
        .iter()
        .any(|(t, i, tot)| t == "Multi-Stage Privacy Review" && *i == Some(1) && *tot == Some(2)));
    assert!(seen
        .iter()
        .any(|(t, i, tot)| t == "Multi-Stage Privacy Review" && *i == Some(2) && *tot == Some(2)));

    // 3. Check persisted history for rewritten downgrade + after_tool redaction + post-gate withhold.
    let archived = runtime
        .archive()
        .list_session_history("review-tester", Some(MAIN_SESSION_ID), 50, None)
        .unwrap();
    let down_entry = archived
        .iter()
        .find(|e| e.tool_call_id.as_deref() == Some("c-down"))
        .expect("c-down tool result");
    assert!(
        down_entry.content.contains("--mask"),
        "{}",
        down_entry.content
    );
    assert!(
        !down_entry.content.contains("13812345678"),
        "raw mobile leaked: {}",
        down_entry.content
    );
    assert!(
        down_entry.content.contains("138****5678"),
        "{}",
        down_entry.content
    );

    let post_entry = archived
        .iter()
        .find(|e| e.tool_call_id.as_deref() == Some("c-post"))
        .expect("c-post tool result");
    assert!(
        !post_entry.content.contains("SECRET_RAW"),
        "raw output leaked: {}",
        post_entry.content
    );
    assert!(
        post_entry.content.contains("withhold sensitive result"),
        "{}",
        post_entry.content
    );

    // 4. Verify SQLite review_tickets recorded all 4 review flows accurately.
    let tickets = runtime
        .list_review_tickets(Some("review-tester"), None, 20)
        .unwrap();
    assert_eq!(tickets.len(), 4);
    assert!(tickets
        .iter()
        .any(|t| t.title == "Declarative Gate" && t.status == "approved"));
    assert!(tickets
        .iter()
        .any(|t| t.title == "Unmask Query Review" && t.status == "downgraded"));
    let multi = tickets
        .iter()
        .find(|t| t.title == "Multi-Stage Privacy Review")
        .expect("multi-stage ticket");
    assert_eq!(multi.status, "approved");
    assert_eq!(multi.stage_total, 2);
    assert_eq!(multi.stages_history.as_array().map(|a| a.len()), Some(2));
    assert!(tickets
        .iter()
        .any(|t| t.title == "Post-Tool Output Gate" && t.status == "rejected"));
}

#[tokio::test]
async fn agent_foundry_manages_plugins_and_protects_hub() {
    let tmp = tempdir().unwrap();
    let paths = DataPaths::from_data_dir(tmp.path().join(".data"));
    let agents = AgentStore::new(paths.clone());
    agents.ensure_hub_bootstrapped().unwrap();
    agents.cleanup_legacy_governance_agents().unwrap();
    let sessions = SessionStore::new(paths.clone());
    sessions.load_or_create_main(HUB_AGENT_ID).await.unwrap();
    let archive = ArchiveStore::open(paths.db_path()).unwrap();
    let memory = MemoryStore::open(paths.clone()).unwrap();
    let tasks = HubTaskStore::open(paths.clone()).unwrap();
    let caps = dev_fixture_capabilities();

    let llm = Arc::new(ScriptedLlm::new(vec![
        CompletionResponse {
            id: "r1".into(),
            model: "mock".into(),
            provider_id: "mock".into(),
            tool_calls: vec![
                ToolCall {
                    id: "c1".into(),
                    name: "agent_foundry".into(),
                    arguments: json!({
                        "action": "create",
                        "agent_id": "ops-specialist",
                        "name": "运维专家",
                        "plugins": ["ops-pack"],
                        "device_id": "dev-184",
                        "workspace": "/srv/ops"
                    }),
                },
                ToolCall {
                    id: "c2".into(),
                    name: "agent_foundry".into(),
                    arguments: json!({
                        "action": "patch_capabilities",
                        "agent_id": "ops-specialist",
                        "add_plugins": ["moraops", "ops-pack"],
                        "remove_plugins": ["ops-pack"]
                    }),
                },
                ToolCall {
                    id: "c3".into(),
                    name: "agent_foundry".into(),
                    arguments: json!({
                        "action": "update",
                        "agent_id": "ops-specialist",
                        "model": "model-a"
                    }),
                },
            ],
            ..Default::default()
        },
        CompletionResponse {
            id: "r2".into(),
            model: "mock".into(),
            provider_id: "mock".into(),
            content: "configured".into(),
            ..Default::default()
        },
    ]));

    let runtime = Runtime::with_custom_client(
        llm,
        AcpRuntime::default(),
        "mock",
        agents.clone(),
        sessions,
        archive,
        memory,
        tasks,
        caps,
        CompactPolicy::default(),
        tmp.path(),
    );

    let out = runtime
        .run_turn(
            TurnRequest {
                agent_id: HUB_AGENT_ID.into(),
                session_id: MAIN_SESSION_ID.into(),
                message: "configure specialist".into(),
                images: Vec::new(),
                model_override: None,
            },
            None,
        )
        .await
        .unwrap();
    assert_eq!(out.content, "configured");

    let spec = agents.get("ops-specialist").unwrap();
    assert_eq!(spec.plugins, vec!["moraops".to_owned()]);
    assert_eq!(spec.device_id.as_deref(), Some("dev-184"));
    assert_eq!(spec.workspace.as_deref(), Some("/srv/ops"));
    assert_eq!(spec.model.as_deref(), Some("model-a"));

    // Intelligence hub cannot be retired; legacy governance officers are not bootstrapped.
    assert!(runtime.retire_agent(HUB_AGENT_ID, None).await.is_err());
    for officer_id in crate::domain::GOVERNANCE_AGENT_IDS {
        assert!(agents.get(officer_id).is_err());
    }
}

struct ForkReuseMockLlm {
    recorded: Arc<Mutex<Vec<CompletionRequest>>>,
    handler: Box<dyn Fn(usize, &CompletionRequest) -> CompletionResponse + Send + Sync>,
}

impl ForkReuseMockLlm {
    fn new(
        handler: impl Fn(usize, &CompletionRequest) -> CompletionResponse + Send + Sync + 'static,
    ) -> Self {
        Self {
            recorded: Arc::new(Mutex::new(Vec::new())),
            handler: Box::new(handler),
        }
    }
}

#[async_trait]
impl LlmClient for ForkReuseMockLlm {
    async fn complete(
        &self,
        req: CompletionRequest,
        events: Option<EventSink>,
        _cancel: Option<&mut watch::Receiver<bool>>,
    ) -> Result<CompletionResponse, LlmError> {
        let idx = {
            let mut guard = self.recorded.lock().unwrap();
            let i = guard.len();
            guard.push(req.clone());
            i
        };
        let resp = (self.handler)(idx, &req);
        if let Some(tx) = events {
            if !resp.content.is_empty() {
                let _ = tx.send(LlmStreamEvent::ContentDelta(resp.content.clone()));
            }
        }
        Ok(resp)
    }
}

fn last_tool_json(req: &CompletionRequest) -> Option<Value> {
    req.messages
        .iter()
        .rev()
        .find(|m| m.role == MessageRole::Tool)
        .and_then(|m| serde_json::from_str::<Value>(&m.content).ok())
}

#[tokio::test]
async fn session_open_warm_reuses_archived_keep_open_fork_and_preserves_context() {
    let tmp = tempdir().unwrap();
    let workspace = tmp.path().join("workspace");
    std::fs::create_dir_all(&workspace).unwrap();
    let paths = DataPaths::from_data_dir(tmp.path().join(".data"));

    let agents = AgentStore::new(paths.clone());
    agents.ensure_hub_bootstrapped().unwrap();
    let sessions = SessionStore::new(paths.clone());
    let archive = ArchiveStore::open(paths.db_path()).unwrap();
    let memory = MemoryStore::open(paths.clone()).unwrap();
    let tasks = HubTaskStore::open(paths.clone()).unwrap();
    let caps = dev_fixture_capabilities();

    let saved_sid = Arc::new(Mutex::new(None::<String>));
    let status_snapshot = Arc::new(Mutex::new(None::<Value>));
    let second_open_result = Arc::new(Mutex::new(None::<Value>));

    let sid_ref = saved_sid.clone();
    let status_ref = status_snapshot.clone();
    let open2_ref = second_open_result.clone();

    let mock = Arc::new(ForkReuseMockLlm::new(move |idx, req| {
        let wid = req.window_id.as_deref().unwrap_or("");
        if wid == "main" {
            match idx {
                0 => CompletionResponse {
                    id: "m0".into(),
                    model: "mock".into(),
                    provider_id: "mock".into(),
                    content: String::new(),
                    tool_calls: vec![ToolCall {
                        id: "tc0".into(),
                        name: "session_open".into(),
                        arguments: json!({
                            "goal": "Phase 1 auth middleware inspection",
                            "engine": "api",
                            "keep_open": true
                        }),
                    }],
                    ..Default::default()
                },
                2 => {
                    let tool_out = last_tool_json(req).expect("session_open output");
                    let sid = tool_out["session_id"].as_str().unwrap().to_owned();
                    *sid_ref.lock().unwrap() = Some(sid);
                    CompletionResponse {
                        id: "m1".into(),
                        model: "mock".into(),
                        provider_id: "mock".into(),
                        content: String::new(),
                        tool_calls: vec![ToolCall {
                            id: "tc1".into(),
                            name: "session_status".into(),
                            arguments: json!({ "include_archived": true }),
                        }],
                        ..Default::default()
                    }
                }
                3 => {
                    let tool_out = last_tool_json(req).expect("session_status output");
                    *status_ref.lock().unwrap() = Some(tool_out);
                    CompletionResponse {
                        id: "m2".into(),
                        model: "mock".into(),
                        provider_id: "mock".into(),
                        content: "Phase 1 archived warm.".into(),
                        ..Default::default()
                    }
                }
                4 => {
                    let reuse_sid = sid_ref.lock().unwrap().clone().unwrap();
                    CompletionResponse {
                        id: "m3".into(),
                        model: "mock".into(),
                        provider_id: "mock".into(),
                        content: String::new(),
                        tool_calls: vec![ToolCall {
                            id: "tc2".into(),
                            name: "session_open".into(),
                            arguments: json!({
                                "goal": "Phase 2 refresh token endpoint check",
                                "engine": "api",
                                "reuse_session_id": reuse_sid,
                                "keep_open": false
                            }),
                        }],
                        ..Default::default()
                    }
                }
                _ => {
                    if let Some(tool_out) = last_tool_json(req) {
                        *open2_ref.lock().unwrap() = Some(tool_out);
                    }
                    CompletionResponse {
                        id: "m4".into(),
                        model: "mock".into(),
                        provider_id: "mock".into(),
                        content: "Phase 2 reused warm fork.".into(),
                        ..Default::default()
                    }
                }
            }
        } else if wid.starts_with("fork-") && idx == 1 {
            CompletionResponse {
                id: "f1".into(),
                model: "mock".into(),
                provider_id: "mock".into(),
                content: "Token verification is in middleware/auth.rs:verify_bearer.".into(),
                ..Default::default()
            }
        } else {
            CompletionResponse {
                id: "f2".into(),
                model: "mock".into(),
                provider_id: "mock".into(),
                content: "Refresh endpoint confirmed reusing auth middleware findings.".into(),
                ..Default::default()
            }
        }
    }));

    let recorded = mock.recorded.clone();
    let runtime = Runtime::with_custom_client(
        mock,
        AcpRuntime::default(),
        "mock",
        agents,
        sessions.clone(),
        archive,
        memory,
        tasks,
        caps,
        CompactPolicy::default(),
        &workspace,
    );

    runtime
        .run_turn(
            TurnRequest {
                agent_id: HUB_AGENT_ID.into(),
                session_id: MAIN_SESSION_ID.into(),
                message: "先查一下 auth middleware".into(),
                images: Vec::new(),
                model_override: None,
            },
            None,
        )
        .await
        .unwrap();

    let fork1_sid = saved_sid.lock().unwrap().clone().expect("fork1 sid");
    // keep_open=true keeps warm hot session until closed without archive.
    assert!(sessions.get(HUB_AGENT_ID, &fork1_sid).await.is_ok());

    let status_val = status_snapshot.lock().unwrap().clone().expect("status");
    let archived_list = status_val
        .get("archived_reusable")
        .or_else(|| status_val.get("reusable_archived"))
        .and_then(|v| v.as_array())
        .expect("archived_reusable array");
    let warm_item = archived_list
        .iter()
        .find(|v| v["session_id"].as_str() == Some(fork1_sid.as_str()))
        .expect("fork1 present in archived_reusable");
    assert_eq!(warm_item["reuse_source"].as_str(), Some("warm_hot"));

    runtime
        .run_turn(
            TurnRequest {
                agent_id: HUB_AGENT_ID.into(),
                session_id: MAIN_SESSION_ID.into(),
                message: "顺着刚才的结论继续查 refresh".into(),
                images: Vec::new(),
                model_override: None,
            },
            None,
        )
        .await
        .unwrap();

    let open2 = second_open_result.lock().unwrap().clone().expect("open2");
    assert_eq!(open2["reused"].as_bool(), Some(true));
    assert_eq!(open2["reuse_mode"].as_str(), Some("warm_reopened"));
    assert_eq!(
        open2["reused_from_session_id"].as_str(),
        Some(fork1_sid.as_str())
    );
    assert_eq!(open2["session_id"].as_str(), Some(fork1_sid.as_str()));

    let reqs = recorded.lock().unwrap();
    let fork2_req = reqs
        .iter()
        .filter(|r| r.window_id.as_deref() == Some(fork1_sid.as_str()))
        .nth(1)
        .expect("second completion request on same fork session_id");
    let joined_msgs = fork2_req
        .messages
        .iter()
        .map(|m| m.content.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        joined_msgs.contains("middleware/auth.rs:verify_bearer"),
        "reused warm fork must carry prior assistant finding, got:\n{joined_msgs}"
    );
    assert!(
        joined_msgs.contains("Phase 2 refresh token endpoint check"),
        "reused warm fork must receive new goal"
    );

    // Phase 2 ran with keep_open=false, so hot file is cleaned up again cleanly.
    assert!(sessions.get(HUB_AGENT_ID, &fork1_sid).await.is_err());
    assert_eq!(sessions.list(HUB_AGENT_ID).unwrap().len(), 1);
}

#[tokio::test]
async fn session_open_cold_hydrates_cleaned_one_shot_fork_from_sqlite_archive() {
    let tmp = tempdir().unwrap();
    let workspace = tmp.path().join("workspace");
    std::fs::create_dir_all(&workspace).unwrap();
    let paths = DataPaths::from_data_dir(tmp.path().join(".data"));

    let agents = AgentStore::new(paths.clone());
    agents.ensure_hub_bootstrapped().unwrap();
    let sessions = SessionStore::new(paths.clone());
    let archive = ArchiveStore::open(paths.db_path()).unwrap();
    let memory = MemoryStore::open(paths.clone()).unwrap();
    let tasks = HubTaskStore::open(paths.clone()).unwrap();
    let caps = dev_fixture_capabilities();

    let saved_sid = Arc::new(Mutex::new(None::<String>));
    let status_snapshot = Arc::new(Mutex::new(None::<Value>));
    let cold_open_result = Arc::new(Mutex::new(None::<Value>));
    let seeded_open_result = Arc::new(Mutex::new(None::<Value>));

    let sid_ref = saved_sid.clone();
    let status_ref = status_snapshot.clone();
    let cold_ref = cold_open_result.clone();
    let seeded_ref = seeded_open_result.clone();

    let mock = Arc::new(ForkReuseMockLlm::new(move |idx, req| {
        let wid = req.window_id.as_deref().unwrap_or("");
        if wid == "main" {
            match idx {
                0 => CompletionResponse {
                    id: "c0".into(),
                    model: "mock".into(),
                    provider_id: "mock".into(),
                    content: String::new(),
                    tool_calls: vec![ToolCall {
                        id: "tc0".into(),
                        name: "session_open".into(),
                        arguments: json!({
                            "goal": "Cold pass 1 invoice rules audit",
                            "engine": "api",
                            "keep_open": false
                        }),
                    }],
                    ..Default::default()
                },
                2 => {
                    let tool_out = last_tool_json(req).expect("first session_open out");
                    *sid_ref.lock().unwrap() =
                        Some(tool_out["session_id"].as_str().unwrap().to_owned());
                    CompletionResponse {
                        id: "c1".into(),
                        model: "mock".into(),
                        provider_id: "mock".into(),
                        content: String::new(),
                        tool_calls: vec![ToolCall {
                            id: "tc1".into(),
                            name: "session_status".into(),
                            arguments: json!({ "include_archived": true }),
                        }],
                        ..Default::default()
                    }
                }
                3 => {
                    *status_ref.lock().unwrap() = last_tool_json(req);
                    CompletionResponse {
                        id: "c2".into(),
                        model: "mock".into(),
                        provider_id: "mock".into(),
                        content: "One-shot finished and cleaned.".into(),
                        ..Default::default()
                    }
                }
                4 => {
                    let reuse_sid = sid_ref.lock().unwrap().clone().unwrap();
                    CompletionResponse {
                        id: "c3".into(),
                        model: "mock".into(),
                        provider_id: "mock".into(),
                        content: String::new(),
                        tool_calls: vec![ToolCall {
                            id: "tc2".into(),
                            name: "session_open".into(),
                            arguments: json!({
                                "goal": "Cold pass 2 discount edge cases",
                                "engine": "api",
                                "reuse_session_id": reuse_sid,
                                "keep_open": false
                            }),
                        }],
                        ..Default::default()
                    }
                }
                5 => CompletionResponse {
                    id: "c4".into(),
                    model: "mock".into(),
                    provider_id: "mock".into(),
                    content: "wait".into(),
                    ..Default::default()
                },
                6 => {
                    *cold_ref.lock().unwrap() = last_tool_json(req);
                    CompletionResponse {
                        id: "c5".into(),
                        model: "mock".into(),
                        provider_id: "mock".into(),
                        content: "Cold pass 2 complete.".into(),
                        ..Default::default()
                    }
                }
                7 => CompletionResponse {
                    id: "c6".into(),
                    model: "mock".into(),
                    provider_id: "mock".into(),
                    content: String::new(),
                    tool_calls: vec![ToolCall {
                        id: "tc3".into(),
                        name: "session_open".into(),
                        arguments: json!({
                            "goal": "Verify tail compaction on cold seed",
                            "engine": "api",
                            "reuse_session_id": "fork-cold-seed",
                            "keep_open": false
                        }),
                    }],
                    ..Default::default()
                },
                _ => {
                    if let Some(out) = last_tool_json(req) {
                        *seeded_ref.lock().unwrap() = Some(out);
                    }
                    CompletionResponse {
                        id: "c7".into(),
                        model: "mock".into(),
                        provider_id: "mock".into(),
                        content: "Seeded cold hydration verified.".into(),
                        ..Default::default()
                    }
                }
            }
        } else if idx == 1 {
            CompletionResponse {
                id: "f1".into(),
                model: "mock".into(),
                provider_id: "mock".into(),
                content: "Invoice tax uses bps integer column invoice_tax_bps.".into(),
                ..Default::default()
            }
        } else {
            CompletionResponse {
                id: "f2".into(),
                model: "mock".into(),
                provider_id: "mock".into(),
                content: "Checked cold-rehydrated follow-up.".into(),
                ..Default::default()
            }
        }
    }));

    let recorded = mock.recorded.clone();
    let runtime = Runtime::with_custom_client(
        mock,
        AcpRuntime::default(),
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

    // Turn 1: one-shot fork cleans up hot file on finish.
    runtime
        .run_turn(
            TurnRequest {
                agent_id: HUB_AGENT_ID.into(),
                session_id: MAIN_SESSION_ID.into(),
                message: "一次性审计发票规则".into(),
                images: Vec::new(),
                model_override: None,
            },
            None,
        )
        .await
        .unwrap();

    let fork1_sid = saved_sid.lock().unwrap().clone().expect("fork1 sid");
    assert!(
        sessions.get(HUB_AGENT_ID, &fork1_sid).await.is_err(),
        "one-shot keep_open=false must clean hot JSON file"
    );
    assert_eq!(sessions.list(HUB_AGENT_ID).unwrap().len(), 1);

    let status_val = status_snapshot.lock().unwrap().clone().expect("status");
    let archived_list = status_val
        .get("archived_reusable")
        .or_else(|| status_val.get("reusable_archived"))
        .and_then(|v| v.as_array())
        .expect("archived_reusable array");
    let cold_item = archived_list
        .iter()
        .find(|v| v["session_id"].as_str() == Some(fork1_sid.as_str()))
        .expect("cleaned one-shot fork listed for cold archive reuse");
    assert_eq!(cold_item["reuse_source"].as_str(), Some("cold_archive"));

    // Turn 2: cold hydrate cleaned one-shot fork.
    runtime
        .run_turn(
            TurnRequest {
                agent_id: HUB_AGENT_ID.into(),
                session_id: MAIN_SESSION_ID.into(),
                message: "冷恢复刚才的一次性子窗口继续查折扣".into(),
                images: Vec::new(),
                model_override: None,
            },
            None,
        )
        .await
        .unwrap();

    let cold_out = cold_open_result.lock().unwrap().clone().expect("cold out");
    assert_eq!(cold_out["reused"].as_bool(), Some(true));
    assert_eq!(cold_out["reuse_mode"].as_str(), Some("cold_hydrated"));
    assert_eq!(
        cold_out["reused_from_session_id"].as_str(),
        Some(fork1_sid.as_str())
    );
    assert_eq!(sessions.list(HUB_AGENT_ID).unwrap().len(), 1);

    // Pre-seed 12 clean messages + 2 tool-call rows into SQLite archive for `fork-cold-seed`
    // to verify tail truncation (<=8 clean entries) + summary digest + tool_call exclusion.
    for i in 1..=14 {
        let is_tool_row = i == 3 || i == 4;
        let role = if is_tool_row {
            if i == 3 {
                MessageRole::Assistant
            } else {
                MessageRole::Tool
            }
        } else if i % 2 == 1 {
            MessageRole::User
        } else {
            MessageRole::Assistant
        };
        let tool_calls = if i == 3 {
            vec![ToolCall {
                id: "tc_seed".into(),
                name: "read".into(),
                arguments: json!({ "path": "foo.rs" }),
            }]
        } else {
            Vec::new()
        };
        let content = if i == 3 {
            String::new()
        } else if i == 4 {
            "raw tool output marker SKIP_THIS_TOOL_ROW".into()
        } else {
            format!("cold seed clean line {i}")
        };
        archive
            .append(&NewHistoryEntry {
                agent_id: HUB_AGENT_ID,
                session_id: "fork-cold-seed",
                session_kind: SessionKind::Fork,
                role,
                content: &content,
                thinking: None,
                tool_calls: &tool_calls,
                tool_call_id: if i == 4 { Some("tc_seed") } else { None },
                tool_name: if i == 4 { Some("read") } else { None },
                tool_path: None,
                created_at: Utc::now(),
            })
            .unwrap();
    }

    runtime
        .run_turn(
            TurnRequest {
                agent_id: HUB_AGENT_ID.into(),
                session_id: MAIN_SESSION_ID.into(),
                message: "冷恢复 fork-cold-seed验证摘要与尾部窗口".into(),
                images: Vec::new(),
                model_override: None,
            },
            None,
        )
        .await
        .unwrap();

    let seeded_out = seeded_open_result
        .lock()
        .unwrap()
        .clone()
        .expect("seeded out");
    assert_eq!(seeded_out["reused"].as_bool(), Some(true));
    assert_eq!(seeded_out["reuse_mode"].as_str(), Some("cold_hydrated"));

    let reqs = recorded.lock().unwrap();
    let fork1_cold_req = reqs
        .iter()
        .filter(|r| r.window_id.as_deref() == Some(fork1_sid.as_str()))
        .nth(1)
        .expect("cold-hydrated request for fork1");
    let fork1_text = fork1_cold_req
        .messages
        .iter()
        .map(|m| m.content.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        fork1_text.contains("invoice_tax_bps"),
        "cold hydration must restore prior assistant conclusion: {fork1_text}"
    );

    let seeded_req = reqs
        .iter()
        .find(|r| r.window_id.as_deref() == Some("fork-cold-seed"))
        .expect("cold-hydrated request for fork-cold-seed");
    let seeded_all = seeded_req
        .messages
        .iter()
        .map(|m| m.content.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        !seeded_all.contains("SKIP_THIS_TOOL_ROW"),
        "tool rows must not pollute hydrated history"
    );
    assert!(
        seeded_all.contains("cold seed clean line 14"),
        "recent tail messages must be present"
    );
    assert!(
        seeded_all.contains("早期对话摘要:") && seeded_all.contains("cold seed clean line 1"),
        "earlier clean lines beyond tail must be folded into summary"
    );
}

#[tokio::test]
async fn session_open_reuse_enforces_guardrails_and_falls_back_cleanly() {
    let tmp = tempdir().unwrap();
    let workspace = tmp.path().join("workspace");
    std::fs::create_dir_all(&workspace).unwrap();
    let paths = DataPaths::from_data_dir(tmp.path().join(".data"));

    let agents = AgentStore::new(paths.clone());
    agents.ensure_hub_bootstrapped().unwrap();
    let sessions = SessionStore::new(paths.clone());
    let archive = ArchiveStore::open(paths.db_path()).unwrap();
    let memory = MemoryStore::open(paths.clone()).unwrap();
    let tasks = HubTaskStore::open(paths.clone()).unwrap();
    let caps = dev_fixture_capabilities();

    let now = Utc::now();
    let base_entry = |seq: i64, content: &str| SessionEntry {
        seq,
        role: if seq % 2 == 1 {
            MessageRole::User
        } else {
            MessageRole::Assistant
        },
        content: content.to_owned(),
        thinking: None,
        images: Vec::new(),
        tool_calls: Vec::new(),
        tool_call_id: None,
        tool_name: None,
        tool_path: None,
        tool_paths: Vec::new(),
        responses_output: Vec::new(),
        created_at: now,
    };

    // 1. Oversized closed fork (>40 entries)
    sessions
        .create(&HotSession {
            id: "fork-oversized".into(),
            agent_id: HUB_AGENT_ID.into(),
            kind: SessionKind::Fork,
            engine: SessionEngine::Api,
            model: None,
            target_device: None,
            acp_device: None,
            acp_host_device: None,
            acp_session_id: None,
            acp_pending_sync_seqs: Vec::new(),
            acp_synced_guide_hash: None,
            acp_mode: None,
            acp_model: None,
            acp_usage: None,
            parent_session_id: Some(MAIN_SESSION_ID.into()),
            goal: Some("big".into()),
            cwd: Some(workspace.display().to_string()),
            capability: None,
            background: false,
            keep_open: true,
            status: SessionStatus::Closed,
            summary: None,
            watermark_seq: 0,
            activated_tool_groups: Vec::new(),
            entries: (1..=45)
                .map(|i| base_entry(i, &format!("msg {i}")))
                .collect(),
            created_at: now,
            updated_at: now,
        })
        .await
        .unwrap();

    // 2. Expired TTL closed fork (48h old)
    let stale_ts = now - chrono::Duration::hours(48);
    sessions
        .create(&HotSession {
            id: "fork-stale-ttl".into(),
            agent_id: HUB_AGENT_ID.into(),
            kind: SessionKind::Fork,
            engine: SessionEngine::Api,
            model: None,
            target_device: None,
            acp_device: None,
            acp_host_device: None,
            acp_session_id: None,
            acp_pending_sync_seqs: Vec::new(),
            acp_synced_guide_hash: None,
            acp_mode: None,
            acp_model: None,
            acp_usage: None,
            parent_session_id: Some(MAIN_SESSION_ID.into()),
            goal: Some("stale".into()),
            cwd: Some(workspace.display().to_string()),
            capability: None,
            background: false,
            keep_open: true,
            status: SessionStatus::Closed,
            summary: None,
            watermark_seq: 0,
            activated_tool_groups: Vec::new(),
            entries: vec![base_entry(1, "old msg")],
            created_at: stale_ts,
            updated_at: stale_ts,
        })
        .await
        .unwrap();

    // 3. Engine mismatch closed fork (ACP vs API)
    sessions
        .create(&HotSession {
            id: "fork-acp-engine".into(),
            agent_id: HUB_AGENT_ID.into(),
            kind: SessionKind::Fork,
            engine: SessionEngine::Acp {
                agent_id: "codex".into(),
            },
            model: None,
            target_device: None,
            acp_device: None,
            acp_host_device: None,
            acp_session_id: None,
            acp_pending_sync_seqs: Vec::new(),
            acp_synced_guide_hash: None,
            acp_mode: None,
            acp_model: None,
            acp_usage: None,
            parent_session_id: Some(MAIN_SESSION_ID.into()),
            goal: Some("acp".into()),
            cwd: Some(workspace.display().to_string()),
            capability: None,
            background: false,
            keep_open: true,
            status: SessionStatus::Closed,
            summary: None,
            watermark_seq: 0,
            activated_tool_groups: Vec::new(),
            entries: vec![base_entry(1, "acp msg")],
            created_at: now,
            updated_at: now,
        })
        .await
        .unwrap();

    let outputs = Arc::new(Mutex::new(Vec::<(String, Value)>::new()));
    let outs_ref = outputs.clone();
    let targets = Arc::new(Mutex::new(VecDeque::from([
        "main".to_owned(),
        "bg-999".to_owned(),
        "fork-oversized".to_owned(),
        "fork-stale-ttl".to_owned(),
        "fork-acp-engine".to_owned(),
        "fork-nonexistent".to_owned(),
    ])));
    let targets_ref = targets.clone();
    let active_target = Arc::new(Mutex::new(None::<String>));
    let active_ref = active_target.clone();

    let mock = Arc::new(ForkReuseMockLlm::new(move |_idx, req| {
        let wid = req.window_id.as_deref().unwrap_or("");
        if wid == "main" {
            if let Some(last_out) = last_tool_json(req) {
                if let Some(prev) = active_ref.lock().unwrap().take() {
                    outs_ref.lock().unwrap().push((prev, last_out));
                }
            }
            if let Some(next_sid) = targets_ref.lock().unwrap().pop_front() {
                *active_ref.lock().unwrap() = Some(next_sid.clone());
                CompletionResponse {
                    id: format!("g-{next_sid}"),
                    model: "mock".into(),
                    provider_id: "mock".into(),
                    content: String::new(),
                    tool_calls: vec![ToolCall {
                        id: format!("tc-{next_sid}"),
                        name: "session_open".into(),
                        arguments: json!({
                            "goal": format!("Try reusing {next_sid}"),
                            "engine": "api",
                            "reuse_session_id": next_sid,
                            "keep_open": false
                        }),
                    }],
                    ..Default::default()
                }
            } else {
                CompletionResponse {
                    id: "g-done".into(),
                    model: "mock".into(),
                    provider_id: "mock".into(),
                    content: "All guardrail checks finished.".into(),
                    ..Default::default()
                }
            }
        } else {
            CompletionResponse {
                id: "gf".into(),
                model: "mock".into(),
                provider_id: "mock".into(),
                content: "Fallback fresh fork executed cleanly.".into(),
                ..Default::default()
            }
        }
    }));

    let runtime = Runtime::with_custom_client(
        mock,
        AcpRuntime::default(),
        "mock",
        agents,
        sessions.clone(),
        archive,
        memory,
        tasks,
        caps,
        CompactPolicy::default(),
        &workspace,
    );

    runtime
        .run_turn(
            TurnRequest {
                agent_id: HUB_AGENT_ID.into(),
                session_id: MAIN_SESSION_ID.into(),
                message: "测试所有复用拦截规则".into(),
                images: Vec::new(),
                model_override: None,
            },
            None,
        )
        .await
        .unwrap();

    let results = outputs.lock().unwrap();
    assert_eq!(results.len(), 6);
    for (requested, val) in results.iter() {
        assert_eq!(
            val["reused"].as_bool(),
            Some(false),
            "expected {requested} reuse to be rejected, got {val}"
        );
        assert_eq!(
            val["reuse_mode"].as_str(),
            Some("fresh_fallback"),
            "expected fresh_fallback for {requested}, got {val}"
        );
        let new_sid = val["session_id"].as_str().unwrap();
        assert_ne!(new_sid, requested);
        assert!(new_sid.starts_with("fork-"));
        assert!(
            val["reuse_rejected_reason"]
                .as_str()
                .is_some_and(|r| !r.is_empty()),
            "expected non-empty rejection reason for {requested}"
        );
    }

    // Main session remains untouched and intact.
    let main_hot = sessions.get(HUB_AGENT_ID, MAIN_SESSION_ID).await.unwrap();
    assert_eq!(main_hot.kind, SessionKind::Main);
}

#[tokio::test]
async fn session_close_archive_preserves_warm_fork_for_reuse() {
    let tmp = tempdir().unwrap();
    let workspace = tmp.path().join("workspace");
    std::fs::create_dir_all(&workspace).unwrap();
    let paths = DataPaths::from_data_dir(tmp.path().join(".data"));

    let agents = AgentStore::new(paths.clone());
    agents.ensure_hub_bootstrapped().unwrap();
    let sessions = SessionStore::new(paths.clone());
    let archive = ArchiveStore::open(paths.db_path()).unwrap();
    let memory = MemoryStore::open(paths.clone()).unwrap();
    let tasks = HubTaskStore::open(paths.clone()).unwrap();
    let caps = dev_fixture_capabilities();

    let now = Utc::now();
    for sid in ["fork-warm-a", "fork-warm-b"] {
        sessions
            .create(&HotSession {
                id: sid.into(),
                agent_id: HUB_AGENT_ID.into(),
                kind: SessionKind::Fork,
                engine: SessionEngine::Api,
                model: None,
                target_device: None,
                acp_device: None,
                acp_host_device: None,
                acp_session_id: None,
                acp_pending_sync_seqs: Vec::new(),
            acp_synced_guide_hash: None,
                acp_mode: None,
                acp_model: None,
                acp_usage: None,
                parent_session_id: Some(MAIN_SESSION_ID.into()),
                goal: Some(format!("goal {sid}")),
                cwd: Some(workspace.display().to_string()),
                capability: None,
                background: false,
                keep_open: false,
                status: SessionStatus::Active,
                summary: None,
                watermark_seq: 0,
                activated_tool_groups: Vec::new(),
                entries: vec![SessionEntry {
                    seq: 1,
                    role: MessageRole::User,
                    content: format!("work in {sid}"),
                    thinking: None,
                    images: Vec::new(),
                    tool_calls: Vec::new(),
                    tool_call_id: None,
                    tool_name: None,
                    tool_path: None,
                    tool_paths: Vec::new(),
                    responses_output: Vec::new(),
                    created_at: now,
                }],
                created_at: now,
                updated_at: now,
            })
            .await
            .unwrap();
    }

    let close_a_out = Arc::new(Mutex::new(None::<Value>));
    let close_b_out = Arc::new(Mutex::new(None::<Value>));
    let status_out = Arc::new(Mutex::new(None::<Value>));
    let ca_ref = close_a_out.clone();
    let cb_ref = close_b_out.clone();
    let st_ref = status_out.clone();

    let mock = Arc::new(ForkReuseMockLlm::new(move |idx, req| match idx {
        0 => CompletionResponse {
            id: "s0".into(),
            model: "mock".into(),
            provider_id: "mock".into(),
            content: String::new(),
            tool_calls: vec![ToolCall {
                id: "ca".into(),
                name: "session_close".into(),
                arguments: json!({
                    "session_id": "fork-warm-a",
                    "archive": true
                }),
            }],
            ..Default::default()
        },
        1 => {
            *ca_ref.lock().unwrap() = last_tool_json(req);
            CompletionResponse {
                id: "s1".into(),
                model: "mock".into(),
                provider_id: "mock".into(),
                content: String::new(),
                tool_calls: vec![ToolCall {
                    id: "cb".into(),
                    name: "session_close".into(),
                    arguments: json!({
                        "session_id": "fork-warm-b",
                        "archive": false
                    }),
                }],
                ..Default::default()
            }
        }
        2 => {
            *cb_ref.lock().unwrap() = last_tool_json(req);
            CompletionResponse {
                id: "s2".into(),
                model: "mock".into(),
                provider_id: "mock".into(),
                content: String::new(),
                tool_calls: vec![ToolCall {
                    id: "st".into(),
                    name: "session_status".into(),
                    arguments: json!({ "include_archived": true }),
                }],
                ..Default::default()
            }
        }
        _ => {
            *st_ref.lock().unwrap() = last_tool_json(req);
            CompletionResponse {
                id: "s3".into(),
                model: "mock".into(),
                provider_id: "mock".into(),
                content: "Closed forks handled.".into(),
                ..Default::default()
            }
        }
    }));

    let runtime = Runtime::with_custom_client(
        mock,
        AcpRuntime::default(),
        "mock",
        agents,
        sessions.clone(),
        archive,
        memory,
        tasks,
        caps,
        CompactPolicy::default(),
        &workspace,
    );

    runtime
        .run_turn(
            TurnRequest {
                agent_id: HUB_AGENT_ID.into(),
                session_id: MAIN_SESSION_ID.into(),
                message: "关闭 fork-warm-a 并软归档，彻底关闭 fork-warm-b".into(),
                images: Vec::new(),
                model_override: None,
            },
            None,
        )
        .await
        .unwrap();

    let ca = close_a_out.lock().unwrap().clone().expect("close a");
    assert_eq!(ca["ok"].as_bool(), Some(true));
    assert_eq!(ca["archived_session_id"].as_str(), Some("fork-warm-a"));
    assert_eq!(ca["archived"].as_bool(), Some(true));
    assert_eq!(ca["warm_reusable"].as_bool(), Some(true));
    let hot_a = sessions.get(HUB_AGENT_ID, "fork-warm-a").await.unwrap();
    assert_eq!(hot_a.status, SessionStatus::Closed);

    let cb = close_b_out.lock().unwrap().clone().expect("close b");
    assert_eq!(cb["ok"].as_bool(), Some(true));
    assert_eq!(cb["closed_session_id"].as_str(), Some("fork-warm-b"));
    assert!(cb.get("warm_reusable").is_none());
    assert!(sessions.get(HUB_AGENT_ID, "fork-warm-b").await.is_err());

    let st = status_out.lock().unwrap().clone().expect("status");
    let archived_list = st
        .get("archived_reusable")
        .or_else(|| st.get("reusable_archived"))
        .and_then(|v| v.as_array())
        .expect("archived_reusable list");
    assert!(archived_list
        .iter()
        .any(|v| v["session_id"].as_str() == Some("fork-warm-a")
            && v["reuse_source"].as_str() == Some("warm_hot")));
    assert!(!archived_list
        .iter()
        .any(|v| v["session_id"].as_str() == Some("fork-warm-b")));
}

async fn setup_glm_compact_test_task(
    tmp: &tempfile::TempDir,
    llm: Arc<dyn LlmClient>,
    session_id: &str,
) -> (Runtime, crate::domain::HubTask) {
    let (runtime, _) = build_custom_runtime_for_test(
        tmp,
        llm,
        CompactPolicy {
            context_tokens: 1_200,
            soft_watermark_ratio: 0.40,
            keep_recent_entries: 2,
            min_compactable_entries: 2,
        },
    );
    let mut hub = runtime.agents().get(HUB_AGENT_ID).unwrap();
    hub.model = Some("glm-5.3".into());
    hub.reasoning_effort = None;
    runtime.agents().save(&hub).unwrap();

    let mut chat = HotSession::new_main(HUB_AGENT_ID);
    chat.id = session_id.to_owned();
    let now = Utc::now();
    for seq in 1..=6 {
        chat.entries.push(SessionEntry {
            seq,
            role: if seq % 2 == 1 {
                MessageRole::User
            } else {
                MessageRole::Assistant
            },
            content: format!("compact turn {seq} {}", "payload ".repeat(20)),
            thinking: None,
            images: Vec::new(),
            tool_calls: Vec::new(),
            tool_call_id: None,
            tool_name: None,
            tool_path: None,
            tool_paths: Vec::new(),
            responses_output: Vec::new(),
            created_at: now,
        });
    }
    runtime.sessions().create(&chat).await.unwrap();

    let task = match runtime
        .tasks()
        .enqueue_compact(CreateCompactTaskRequest {
            created_by: "test".into(),
            target_agent_id: HUB_AGENT_ID.into(),
            target_session_id: session_id.to_owned(),
            watermark_seq: 4,
            skill_pack: SESSION_COMPACT_CAPABILITY_ID.into(),
            payload: json!({}),
        })
        .unwrap()
    {
        crate::domain::EnqueueTaskOutcome::Created(t) => t,
        _ => panic!("expected created compact task"),
    };
    (runtime, task)
}

#[tokio::test]
async fn compact_session_sets_model_aware_max_output_tokens_and_recovers_from_output_ceiling() {
    struct CompactCeilingMockLlm {
        step: Mutex<usize>,
    }

    #[async_trait]
    impl LlmClient for CompactCeilingMockLlm {
        async fn complete(
            &self,
            req: CompletionRequest,
            _events: Option<EventSink>,
            _cancel: Option<&mut watch::Receiver<bool>>,
        ) -> Result<CompletionResponse, LlmError> {
            let mut guard = self.step.lock().unwrap();
            let step = *guard;
            *guard += 1;
            drop(guard);

            match step {
                0 => {
                    assert_eq!(req.max_output_tokens, Some(16_384));
                    Ok(CompletionResponse {
                        id: "cmp-inspect".into(),
                        model: req.model,
                        provider_id: "mock".into(),
                        content: String::new(),
                        tool_calls: vec![ToolCall {
                            id: "sc-inspect".into(),
                            name: "session_compact_inspect".into(),
                            arguments: json!({ "upto_seq": 4 }),
                        }],
                        ..Default::default()
                    })
                }
                1 => {
                    assert_eq!(req.max_output_tokens, Some(16_384));
                    Ok(CompletionResponse {
                        id: "cmp-ceiling".into(),
                        model: req.model,
                        provider_id: "mock".into(),
                        content: "后半".into(),
                        thinking: "long reasoning...".into(),
                        usage: ceiling_usage(16_384),
                        ..Default::default()
                    })
                }
                2 => {
                    assert_eq!(req.max_output_tokens, Some(32_768));
                    let last_user = req
                        .messages
                        .iter()
                        .rev()
                        .find(|m| m.role == MessageRole::User)
                        .map(|m| m.content.as_str())
                        .unwrap_or("");
                    assert!(
                        last_user.contains("[System continuation]"),
                        "expected continuation nudge, got: {last_user}"
                    );
                    Ok(CompletionResponse {
                        id: "cmp-apply".into(),
                        model: req.model,
                        provider_id: "mock".into(),
                        content: String::new(),
                        tool_calls: vec![ToolCall {
                            id: "sc-apply".into(),
                            name: "session_compact_apply".into(),
                            arguments: json!({
                                "evict_seqs": [1, 2],
                                "fold_seqs": [3, 4],
                                "summary": "### 已定结论\n- 压缩上限升级与续跑恢复验证通过。"
                            }),
                        }],
                        ..Default::default()
                    })
                }
                other => panic!("unexpected extra compact call #{other}"),
            }
        }
    }

    let tmp = tempdir().unwrap();
    let llm = Arc::new(CompactCeilingMockLlm {
        step: Mutex::new(0),
    });
    let (runtime, task) =
        setup_glm_compact_test_task(&tmp, llm.clone(), "chat-compact-ceiling").await;
    let finished = runtime.execute_compact_task(task, None).await.unwrap();
    assert_eq!(finished.status, HubTaskStatus::Completed);
    assert_eq!(*llm.step.lock().unwrap(), 3);
}

#[tokio::test]
async fn compact_session_plain_text_without_truncation_still_fails_immediately() {
    struct PlainTextCompactLlm {
        calls: Mutex<usize>,
    }

    #[async_trait]
    impl LlmClient for PlainTextCompactLlm {
        async fn complete(
            &self,
            req: CompletionRequest,
            _events: Option<EventSink>,
            _cancel: Option<&mut watch::Receiver<bool>>,
        ) -> Result<CompletionResponse, LlmError> {
            *self.calls.lock().unwrap() += 1;
            assert_eq!(req.max_output_tokens, Some(16_384));
            Ok(CompletionResponse {
                id: "cmp-plain".into(),
                model: req.model,
                provider_id: "mock".into(),
                content: "I am done.".into(),
                thinking: String::new(),
                usage: ceiling_usage(20),
                ..Default::default()
            })
        }
    }

    let tmp = tempdir().unwrap();
    let llm = Arc::new(PlainTextCompactLlm {
        calls: Mutex::new(0),
    });
    let (runtime, task) =
        setup_glm_compact_test_task(&tmp, llm.clone(), "chat-compact-plain-fail").await;
    let updated = runtime.execute_compact_task(task, None).await.unwrap();
    assert_eq!(updated.status, HubTaskStatus::Failed);
    assert!(updated
        .error
        .as_deref()
        .unwrap_or("")
        .contains("compact session ended without calling session_compact_apply"));
    assert_eq!(*llm.calls.lock().unwrap(), 1);
}

#[tokio::test]
async fn system_prompt_includes_agent_nickname_and_preserves_original_role_name() {
    let tmp = tempdir().unwrap();
    let paths = DataPaths::from_data_dir(tmp.path().join(".data"));
    let agents = AgentStore::new(paths.clone());
    agents.ensure_hub_bootstrapped().unwrap();
    let sessions = SessionStore::new(paths);

    let mut hub = agents.get(HUB_AGENT_ID).unwrap();
    hub.nickname = Some("阿墨".into());
    agents.save(&hub).unwrap();
    let hub_session = sessions.load_or_create_main(HUB_AGENT_ID).await.unwrap();
    let hub_prompt =
        super::prompt::build_system_prompt(&hub, &hub_session, "", tmp.path(), &[], None);
    assert!(
        hub_prompt.contains("# Role: 阿墨（原名：智能中枢） (`intelligence-hub`)"),
        "hub prompt missing nickname heading:\n{hub_prompt}"
    );

    let mut specialist = crate::domain::AgentConfig::default_hub();
    specialist.id = "coder".into();
    specialist.name = "研发专家".into();
    specialist.nickname = Some("小码".into());
    specialist.is_hub = false;
    agents.create(specialist.clone()).unwrap();
    let spec_session = sessions.load_or_create_main("coder").await.unwrap();
    let spec_prompt =
        super::prompt::build_system_prompt(&specialist, &spec_session, "", tmp.path(), &[], None);
    assert!(
        spec_prompt.contains("# Role: 小码（原名：研发专家） (`coder`)"),
        "specialist prompt missing nickname heading:\n{spec_prompt}"
    );
}

// ---------------------------------------------------------------------------
// #61 session_compact consecutive-failure circuit breaker + retired sessions
// ---------------------------------------------------------------------------

/// Store-level: `compact_failure_streak` counts consecutive failures newest-first,
/// breaks the streak on the newest completed task, and isolates per (agent, session).
#[test]
fn compact_failure_streak_counts_consecutive_and_breaks_on_success() {
    let tmp = tempdir().unwrap();
    let paths = DataPaths::from_data_dir(tmp.path().join(".data"));
    let store = HubTaskStore::open(paths.clone()).unwrap();

    let mk = |n: i64, session: &str| CreateCompactTaskRequest {
        created_by: "test".into(),
        target_agent_id: HUB_AGENT_ID.into(),
        target_session_id: session.into(),
        watermark_seq: n,
        skill_pack: SESSION_COMPACT_CAPABILITY_ID.into(),
        payload: json!({}),
    };
    let created = |req: CreateCompactTaskRequest| match store.enqueue_compact(req).unwrap() {
        crate::domain::EnqueueTaskOutcome::Created(t) => t,
        crate::domain::EnqueueTaskOutcome::AlreadyInflight(_) => panic!("expected new task"),
    };

    // Two failures for "chat-a" interleaved with one failure for "chat-b" (isolation).
    // (enqueue -> finish one task before enqueuing the next for the same target:
    // `enqueue_compact` deduplicates against pending/running tasks.)
    let t1 = created(mk(1, "chat-a"));
    store.mark_failed(&t1.id, "boom 1").unwrap();
    let tb = created(mk(1, "chat-b"));
    store.mark_failed(&tb.id, "boom b").unwrap();
    let t2 = created(mk(2, "chat-a"));
    store.mark_failed(&t2.id, "boom 2").unwrap();

    let streak_a = store.compact_failure_streak(HUB_AGENT_ID, "chat-a").unwrap();
    assert_eq!(streak_a.consecutive_failures, 2);
    assert_eq!(streak_a.total_failures, 2);
    let streak_b = store.compact_failure_streak(HUB_AGENT_ID, "chat-b").unwrap();
    assert_eq!(streak_b.consecutive_failures, 1);

    // A later success breaks the streak.
    let t3 = created(mk(3, "chat-a"));
    store.mark_completed(&t3.id, json!({ "ok": true })).unwrap();
    let streak_a = store.compact_failure_streak(HUB_AGENT_ID, "chat-a").unwrap();
    assert_eq!(streak_a.consecutive_failures, 0, "success must clear the streak");
    assert_eq!(streak_a.total_failures, 2, "total failures are still recorded");
}

/// Runtime-level: after two consecutive compaction failures, host/patrol scheduling
/// must refuse to create a new task (circuit breaker), while a fresh session still compacts.
#[tokio::test]
async fn compact_circuit_breaker_blocks_rescheduling_after_two_consecutive_failures() {
    let tmp = tempdir().unwrap();
    let (runtime, _) = build_custom_runtime_for_test(
        &tmp,
        Arc::new(ScriptedLlm::new(vec![])),
        CompactPolicy {
            context_tokens: 1_200,
            soft_watermark_ratio: 0.40,
            keep_recent_entries: 2,
            min_compactable_entries: 2,
        },
    );

    // Seed a heavy "chat-stuck" session so patrol would want to compact it.
    let mut stuck = HotSession::new_main(HUB_AGENT_ID);
    stuck.id = "chat-stuck".to_owned();
    let now = Utc::now();
    for seq in 1..=8 {
        stuck.entries.push(SessionEntry {
            seq,
            role: if seq % 2 == 1 { MessageRole::User } else { MessageRole::Assistant },
            content: format!("stuck turn {seq} {}", "payload ".repeat(80)),
            thinking: None,
            images: Vec::new(),
            tool_calls: Vec::new(),
            tool_call_id: None,
            tool_name: None,
            tool_path: None,
            tool_paths: Vec::new(),
            responses_output: Vec::new(),
            created_at: now,
        });
    }
    runtime.sessions().create(&stuck).await.unwrap();

    // Two consecutive failures recorded directly in the task store (simulating the
    // "compact session exceeded max rounds" history of chat-5961ea8a).
    for n in 1..=2 {
        let req = CreateCompactTaskRequest {
            created_by: "host_threshold".into(),
            target_agent_id: HUB_AGENT_ID.into(),
            target_session_id: "chat-stuck".into(),
            watermark_seq: n,
            skill_pack: SESSION_COMPACT_CAPABILITY_ID.into(),
            payload: json!({}),
        };
        let task = match runtime.tasks().enqueue_compact(req).unwrap() {
            crate::domain::EnqueueTaskOutcome::Created(t) => t,
            crate::domain::EnqueueTaskOutcome::AlreadyInflight(_) => panic!("expected new task"),
        };
        runtime
            .tasks()
            .mark_failed(&task.id, "compact session exceeded max rounds (12) without applying patch")
            .unwrap();
    }

    // Patrol must NOT create a third task for the tripped target.
    let created = runtime
        .patrol_and_schedule_compacts("hub_patrol", None)
        .await
        .unwrap();
    assert!(
        !created.iter().any(|t| t.target_session_id == "chat-stuck"),
        "circuit breaker must stop patrol from re-scheduling the tripped session"
    );

    // Direct scheduling is rejected with a structured reason (manual callers see why).
    let err = runtime
        .schedule_compact_task(HUB_AGENT_ID, "chat-stuck", "manual", None, None, None)
        .await
        .unwrap_err();
    assert!(
        err.to_string().contains("circuit breaker"),
        "expected circuit-breaker reason, got: {err}"
    );

    // The breaker must be scoped: another healthy session still schedules normally.
    let mut healthy = HotSession::new_main(HUB_AGENT_ID);
    healthy.id = "chat-healthy".to_owned();
    for seq in 1..=8 {
        healthy.entries.push(SessionEntry {
            seq,
            role: if seq % 2 == 1 { MessageRole::User } else { MessageRole::Assistant },
            content: format!("healthy turn {seq} {}", "payload ".repeat(80)),
            thinking: None,
            images: Vec::new(),
            tool_calls: Vec::new(),
            tool_call_id: None,
            tool_name: None,
            tool_path: None,
            tool_paths: Vec::new(),
            responses_output: Vec::new(),
            created_at: now,
        });
    }
    runtime.sessions().create(&healthy).await.unwrap();
    let (task, created_flag) = runtime
        .schedule_compact_task(HUB_AGENT_ID, "chat-healthy", "manual", None, None, None)
        .await
        .unwrap();
    assert!(created_flag, "healthy session must still be schedulable");
    assert_eq!(task.target_session_id, "chat-healthy");
}

/// Runtime-level: a tripped circuit whose cooldown has already expired must open again
/// (cooldown is a 24h window anchored at the last failure, not a permanent block).
#[tokio::test]
async fn compact_circuit_breaker_reopens_after_cooldown_expires() {
    let tmp = tempdir().unwrap();
    let (runtime, _) = build_custom_runtime_for_test(
        &tmp,
        Arc::new(ScriptedLlm::new(vec![])),
        CompactPolicy {
            context_tokens: 1_200,
            soft_watermark_ratio: 0.40,
            keep_recent_entries: 2,
            min_compactable_entries: 2,
        },
    );

    let mut stuck = HotSession::new_main(HUB_AGENT_ID);
    stuck.id = "chat-stale".to_owned();
    let now = Utc::now();
    for seq in 1..=8 {
        stuck.entries.push(SessionEntry {
            seq,
            role: if seq % 2 == 1 { MessageRole::User } else { MessageRole::Assistant },
            content: format!("stale turn {seq} {}", "payload ".repeat(80)),
            thinking: None,
            images: Vec::new(),
            tool_calls: Vec::new(),
            tool_call_id: None,
            tool_name: None,
            tool_path: None,
            tool_paths: Vec::new(),
            responses_output: Vec::new(),
            created_at: now,
        });
    }
    runtime.sessions().create(&stuck).await.unwrap();

    // Two failures whose finish time is already 25h in the past (cooldown expired).
    let long_ago = Utc::now() - chrono::Duration::hours(25);
    for n in 1..=2 {
        let req = CreateCompactTaskRequest {
            created_by: "host_threshold".into(),
            target_agent_id: HUB_AGENT_ID.into(),
            target_session_id: "chat-stale".into(),
            watermark_seq: n,
            skill_pack: SESSION_COMPACT_CAPABILITY_ID.into(),
            payload: json!({}),
        };
        let task = match runtime.tasks().enqueue_compact(req).unwrap() {
            crate::domain::EnqueueTaskOutcome::Created(t) => t,
            crate::domain::EnqueueTaskOutcome::AlreadyInflight(_) => panic!("expected new task"),
        };
        // Fail, then backdate finished_at through the store's SQLite handle (test-only
        // surgery) so the 24h cooldown window has already expired.
        let _failed = runtime
            .tasks()
            .mark_failed(&task.id, "old failure")
            .unwrap();
        {
            let conn = runtime.tasks().conn_for_tests();
            conn.execute(
                "UPDATE hub_tasks SET finished_at = ?1 WHERE id = ?2",
                rusqlite::params![long_ago.to_rfc3339(), task.id],
            )
            .unwrap();
        }
    }

    let (task, created_flag) = runtime
        .schedule_compact_task(HUB_AGENT_ID, "chat-stale", "manual", None, None, None)
        .await
        .expect("expired cooldown must allow scheduling again");
    assert!(created_flag);
    assert_eq!(task.target_session_id, "chat-stale");
}

/// Runtime-level: retired sessions are excluded from patrol inspection and can never
/// be scheduled (business has migrated to a successor session).
#[tokio::test]
async fn retired_sessions_are_excluded_from_patrol_and_scheduling() {
    let tmp = tempdir().unwrap();
    let (runtime, _) = build_custom_runtime_for_test(
        &tmp,
        Arc::new(ScriptedLlm::new(vec![])),
        CompactPolicy {
            context_tokens: 1_200,
            soft_watermark_ratio: 0.40,
            keep_recent_entries: 2,
            min_compactable_entries: 2,
        },
    );

    let mut migrated = HotSession::new_main(HUB_AGENT_ID);
    migrated.id = "chat-migrated".to_owned();
    let now = Utc::now();
    for seq in 1..=8 {
        migrated.entries.push(SessionEntry {
            seq,
            role: if seq % 2 == 1 { MessageRole::User } else { MessageRole::Assistant },
            content: format!("migrated turn {seq} {}", "payload ".repeat(80)),
            thinking: None,
            images: Vec::new(),
            tool_calls: Vec::new(),
            tool_call_id: None,
            tool_name: None,
            tool_path: None,
            tool_paths: Vec::new(),
            responses_output: Vec::new(),
            created_at: now,
        });
    }
    runtime.sessions().create(&migrated).await.unwrap();

    let retired = runtime
        .retire_session(HUB_AGENT_ID, "chat-migrated", Some("business moved to chat-successor"))
        .await
        .unwrap();
    assert_eq!(retired.status, SessionStatus::Retired);

    // Patrol inspection skips it entirely.
    let reports = runtime.inspect_sessions(Some(HUB_AGENT_ID)).await.unwrap();
    assert!(
        !reports.iter().any(|r| r.session_id == "chat-migrated"),
        "retired sessions must not appear in patrol inspection"
    );

    // Direct scheduling is rejected with the retired reason.
    let err = runtime
        .schedule_compact_task(HUB_AGENT_ID, "chat-migrated", "manual", None, None, None)
        .await
        .unwrap_err();
    assert!(
        err.to_string().contains("retired"),
        "expected retired rejection reason, got: {err}"
    );

    // Main session can never be retired.
    let err = runtime
        .retire_session(HUB_AGENT_ID, MAIN_SESSION_ID, None)
        .await
        .unwrap_err();
    assert!(matches!(err, crate::domain::DomainError::ProtectedMainSession));
}

/// Runtime-level: executing a failing compact task twice trips the breaker and publishes
/// `CompactCooldown` on the second failure so the server can surface a human notice.
#[tokio::test]
async fn compact_task_failure_publishes_cooldown_event_when_threshold_tripped() {
    let (events_tx, mut events_rx) = mpsc::unbounded_channel::<RuntimeEvent>();
    let tmp = tempdir().unwrap();
    let (runtime, _) = build_custom_runtime_for_test(
        &tmp,
        Arc::new(ScriptedLlm::new(vec![])),
        CompactPolicy {
            context_tokens: 1_200,
            soft_watermark_ratio: 0.40,
            keep_recent_entries: 2,
            min_compactable_entries: 2,
        },
    );

    // A session with enough entries to be compactable.
    let mut session = HotSession::new_main(HUB_AGENT_ID);
    session.id = "chat-cooldown".to_owned();
    let now = Utc::now();
    for seq in 1..=8 {
        session.entries.push(SessionEntry {
            seq,
            role: if seq % 2 == 1 { MessageRole::User } else { MessageRole::Assistant },
            content: format!("cooldown turn {seq} {}", "payload ".repeat(80)),
            thinking: None,
            images: Vec::new(),
            tool_calls: Vec::new(),
            tool_call_id: None,
            tool_name: None,
            tool_path: None,
            tool_paths: Vec::new(),
            responses_output: Vec::new(),
            created_at: now,
        });
    }
    runtime.sessions().create(&session).await.unwrap();

    // Seed one prior failure FIRST so this execution's failure becomes the 2nd consecutive.
    let prior = CreateCompactTaskRequest {
        created_by: "test".into(),
        target_agent_id: HUB_AGENT_ID.into(),
        target_session_id: "chat-cooldown".into(),
        watermark_seq: 2,
        skill_pack: SESSION_COMPACT_CAPABILITY_ID.into(),
        payload: json!({}),
    };
    let prior_task = match runtime.tasks().enqueue_compact(prior).unwrap() {
        crate::domain::EnqueueTaskOutcome::Created(t) => t,
        crate::domain::EnqueueTaskOutcome::AlreadyInflight(_) => panic!("expected new task"),
    };
    runtime
        .tasks()
        .mark_failed(&prior_task.id, "compact session exceeded max rounds (12) without applying patch")
        .unwrap();

    let req = CreateCompactTaskRequest {
        created_by: "test".into(),
        target_agent_id: HUB_AGENT_ID.into(),
        target_session_id: "chat-cooldown".into(),
        watermark_seq: 4,
        skill_pack: SESSION_COMPACT_CAPABILITY_ID.into(),
        payload: json!({}),
    };
    let task = match runtime.tasks().enqueue_compact(req).unwrap() {
        crate::domain::EnqueueTaskOutcome::Created(t) => t,
        crate::domain::EnqueueTaskOutcome::AlreadyInflight(_) => panic!("expected new task"),
    };

    // Execute with an LLM that never calls session_compact_apply -> task fails.
    let updated = runtime
        .execute_compact_task(task, Some(events_tx))
        .await
        .unwrap();
    assert_eq!(updated.status, HubTaskStatus::Failed);

    // The CompactCooldown event must have been published on the runtime-wide bus.
    let mut saw_cooldown = false;
    while let Ok(ev) = events_rx.try_recv() {
        if let RuntimeEvent::CompactCooldown {
            target_session_id,
            consecutive_failures,
            ..
        } = ev
        {
            assert_eq!(target_session_id, "chat-cooldown");
            assert_eq!(consecutive_failures, 2);
            saw_cooldown = true;
        }
    }
    assert!(
        saw_cooldown,
        "expected RuntimeEvent::CompactCooldown when the threshold is tripped"
    );

    // And the breaker now blocks further scheduling.
    let err = runtime
        .schedule_compact_task(HUB_AGENT_ID, "chat-cooldown", "hub_patrol", None, None, None)
        .await
        .err()
        .expect("breaker must now block scheduling");
    assert!(err.to_string().contains("circuit breaker"));
}

#[tokio::test]
async fn board_snapshot_prunes_dead_ephemeral_bg_and_compact_attentions() {
    let tmp = tempdir().unwrap();
    let (runtime, _ws) = build_custom_runtime_for_test(
        &tmp,
        Arc::new(ScriptedLlm::new(vec![])),
        CompactPolicy::default(),
    );

    // Dead ephemeral workers left behind after crash/restart (not in cancel_state).
    runtime
        .set_window_focus(
            HUB_AGENT_ID,
            "bg-gatekeeper-incident-dead1",
            "zombie triage",
            None,
            None,
            None,
            None,
        )
        .unwrap();
    runtime
        .set_window_focus(
            HUB_AGENT_ID,
            "compact-dead2",
            "zombie compact",
            None,
            None,
            None,
            None,
        )
        .unwrap();
    // Persisted focus on a normal chat window (must be preserved even when idle).
    runtime
        .set_window_focus(
            HUB_AGENT_ID,
            "chat-alive",
            "persistent user focus",
            None,
            None,
            None,
            None,
        )
        .unwrap();
    // Live running background worker (must remain visible while running).
    let (_tid, _rx) = runtime.register_cancel(HUB_AGENT_ID, "bg-gatekeeper-incident-live1");
    runtime
        .set_window_focus(
            HUB_AGENT_ID,
            "bg-gatekeeper-incident-live1",
            "live triage",
            None,
            None,
            None,
            None,
        )
        .unwrap();

    let snap = runtime.board_snapshot(Some(HUB_AGENT_ID)).unwrap();
    assert!(
        snap.windows
            .iter()
            .any(|w| w.session_id == "bg-gatekeeper-incident-live1" && w.running),
        "live background triage window should remain visible: {snap:?}"
    );
    assert!(
        snap.windows
            .iter()
            .any(|w| w.session_id == "chat-alive" && !w.running && w.current_focus.is_some()),
        "normal chat window focus must be preserved: {snap:?}"
    );
    assert!(
        !snap
            .windows
            .iter()
            .any(|w| w.session_id == "bg-gatekeeper-incident-dead1"
                || w.session_id == "compact-dead2"),
        "dead ephemeral bg-/compact- windows must be pruned: {snap:?}"
    );
    assert_eq!(snap.counts.busy_windows, 2);

    // Verify dead rows were deleted from SQLite as well.
    assert!(runtime
        .board()
        .get_attention(HUB_AGENT_ID, "bg-gatekeeper-incident-dead1")
        .unwrap()
        .is_idle());
    assert!(runtime
        .board()
        .get_attention(HUB_AGENT_ID, "compact-dead2")
        .unwrap()
        .is_idle());
}

#[tokio::test]
async fn recover_on_startup_clears_orphan_ephemeral_window_attentions() {
    let tmp = tempdir().unwrap();
    let (runtime, _ws) = build_custom_runtime_for_test(
        &tmp,
        Arc::new(ScriptedLlm::new(vec![])),
        CompactPolicy::default(),
    );

    runtime
        .set_window_focus(
            HUB_AGENT_ID,
            "bg-gatekeeper-incident-old",
            "old triage",
            None,
            None,
            None,
            None,
        )
        .unwrap();
    runtime
        .set_window_focus(
            HUB_AGENT_ID,
            MAIN_SESSION_ID,
            "main goal",
            None,
            None,
            None,
            None,
        )
        .unwrap();

    runtime.recover_on_startup().await.unwrap();

    assert!(runtime
        .board()
        .get_attention(HUB_AGENT_ID, "bg-gatekeeper-incident-old")
        .unwrap()
        .is_idle());
    assert!(runtime
        .board()
        .get_attention(HUB_AGENT_ID, MAIN_SESSION_ID)
        .unwrap()
        .current_focus
        .is_some());
}

#[tokio::test]
async fn close_session_clears_non_main_window_attention() {
    let tmp = tempdir().unwrap();
    let (runtime, _ws) = build_custom_runtime_for_test(
        &tmp,
        Arc::new(ScriptedLlm::new(vec![])),
        CompactPolicy::default(),
    );

    let sess = runtime
        .create_chat_session(HUB_AGENT_ID, Some("temp"))
        .await
        .unwrap();
    let sid = sess.id.as_str();
    runtime
        .set_window_focus(HUB_AGENT_ID, sid, "working on temp", None, None, None, None)
        .unwrap();
    assert!(runtime
        .board()
        .get_attention(HUB_AGENT_ID, sid)
        .unwrap()
        .current_focus
        .is_some());

    let _ = runtime.close_session(HUB_AGENT_ID, sid).await;
    assert!(runtime
        .board()
        .get_attention(HUB_AGENT_ID, sid)
        .unwrap()
        .is_idle());
}

#[tokio::test]
async fn hub_mind_windows_bind_independent_api_models_without_leaking_to_acp() {
    use crate::domain::{HotSession, HubForkRole, SessionKind, BRAIN_OPS_SESSION_ID};

    struct ModelRecordingLlm {
        seen_models: Arc<Mutex<Vec<String>>>,
    }

    #[async_trait]
    impl LlmClient for ModelRecordingLlm {
        async fn complete(
            &self,
            req: CompletionRequest,
            _events: Option<EventSink>,
            _cancel: Option<&mut watch::Receiver<bool>>,
        ) -> Result<CompletionResponse, LlmError> {
            self.seen_models.lock().unwrap().push(req.model.clone());
            Ok(CompletionResponse {
                id: "model-rec".into(),
                model: req.model,
                provider_id: "mock".into(),
                content: "ok".into(),
                ..Default::default()
            })
        }
    }

    let tmp = tempdir().unwrap();
    let seen_models = Arc::new(Mutex::new(Vec::new()));
    let (runtime, _ws) = build_custom_runtime_for_test(
        &tmp,
        Arc::new(ModelRecordingLlm {
            seen_models: seen_models.clone(),
        }),
        CompactPolicy::default(),
    );

    let mut hub_cfg = runtime.agents().get(HUB_AGENT_ID).unwrap();
    hub_cfg.model = Some("default-api-model".into());
    runtime.agents().save(&hub_cfg).unwrap();

    // Bind distinct API models to `main` & a Hub Fork; leave `brain-ops` unset (inherits default-api-model).
    let mut fork = HotSession::new_main(HUB_AGENT_ID);
    fork.id = "fork-strat-1".into();
    fork.kind = SessionKind::Fork;
    fork.parent_session_id = Some(MAIN_SESSION_ID.into());
    fork.capability = Some(HubForkRole::Research.capability_tag());
    runtime.sessions().create(&fork).await.unwrap();

    let tac = runtime
        .set_session_acp_config(
            HUB_AGENT_ID,
            MAIN_SESSION_ID,
            SessionEngine::Api,
            None,
            Some(Some("tactical-fast-model".into())),
            None,
        )
        .await
        .unwrap();
    assert_eq!(tac.model.as_deref(), Some("tactical-fast-model"));
    assert_eq!(tac.acp_model, None);

    let strat = runtime
        .set_session_acp_config(
            HUB_AGENT_ID,
            "fork-strat-1",
            SessionEngine::Api,
            None,
            Some(Some("strategy-reasoning-model".into())),
            None,
        )
        .await
        .unwrap();
    assert_eq!(strat.model.as_deref(), Some("strategy-reasoning-model"));
    assert_eq!(strat.acp_model, None);

    runtime
        .sessions()
        .load_or_create_hub_mind(HUB_AGENT_ID, BRAIN_OPS_SESSION_ID)
        .await
        .unwrap();

    for sid in [MAIN_SESSION_ID, "fork-strat-1", BRAIN_OPS_SESSION_ID] {
        runtime
            .run_turn(
                TurnRequest {
                    agent_id: HUB_AGENT_ID.into(),
                    session_id: sid.into(),
                    message: format!("hello {sid}"),
                    images: Vec::new(),
                    model_override: None,
                },
                None,
            )
            .await
            .unwrap();
    }

    let recorded = seen_models.lock().unwrap().clone();
    assert_eq!(
        recorded,
        vec![
            "tactical-fast-model".to_owned(),
            "strategy-reasoning-model".to_owned(),
            "default-api-model".to_owned(),
        ]
    );

    // SessionSummary exposes persisted window model overrides.
    let list = runtime.sessions().list(HUB_AGENT_ID).unwrap();
    assert_eq!(
        list.iter()
            .find(|s| s.id == MAIN_SESSION_ID)
            .and_then(|s| s.model.as_deref()),
        Some("tactical-fast-model")
    );
    assert_eq!(
        list.iter()
            .find(|s| s.id == BRAIN_OPS_SESSION_ID)
            .and_then(|s| s.model.as_deref()),
        None
    );

    // Switching `main` to ACP without acp_model MUST NOT leak session.model into acp_model.
    let acp_switched = runtime
        .set_session_acp_config(
            HUB_AGENT_ID,
            MAIN_SESSION_ID,
            SessionEngine::Acp {
                agent_id: "claude".into(),
            },
            None,
            None,
            None,
        )
        .await
        .unwrap();
    assert_eq!(acp_switched.acp_model, None);
    assert_eq!(acp_switched.model.as_deref(), Some("tactical-fast-model"));
}

#[tokio::test]
async fn hub_background_delegation_defaults_callback_to_caller_or_main() {
    use crate::domain::BRAIN_OPS_SESSION_ID;

    struct CallbackRoutingLlm {
        callback_sessions: Arc<Mutex<Vec<String>>>,
        callback_done: Arc<Notify>,
    }

    #[async_trait]
    impl LlmClient for CallbackRoutingLlm {
        async fn complete(
            &self,
            req: CompletionRequest,
            _events: Option<EventSink>,
            _cancel: Option<&mut watch::Receiver<bool>>,
        ) -> Result<CompletionResponse, LlmError> {
            let aid = req.agent_id.clone().unwrap_or_default();
            let sid = req.window_id.clone().unwrap_or_default();
            if aid == "spec-1" {
                return Ok(CompletionResponse {
                    id: "spec-1-done".into(),
                    model: req.model,
                    provider_id: "mock".into(),
                    content: "spec-1 deliverable ok".into(),
                    ..Default::default()
                });
            }
            let last = req.messages.last().unwrap();
            if last.role == MessageRole::Tool {
                return Ok(CompletionResponse {
                    id: "hub-delegated".into(),
                    model: req.model,
                    provider_id: "mock".into(),
                    content: "已后台派发".into(),
                    ..Default::default()
                });
            }
            if last.content.contains("[Delegation Completed]") {
                self.callback_sessions.lock().unwrap().push(sid);
                self.callback_done.notify_one();
                return Ok(CompletionResponse {
                    id: "hub-cb-ack".into(),
                    model: req.model,
                    provider_id: "mock".into(),
                    content: "已接收后台交付".into(),
                    ..Default::default()
                });
            }
            if last.content.contains("委派任务") {
                return Ok(CompletionResponse {
                    id: "hub-call".into(),
                    model: req.model,
                    provider_id: "mock".into(),
                    tool_calls: vec![ToolCall {
                        id: "call-del".into(),
                        name: "hub_orchestrate".into(),
                        arguments: json!({
                            "action": "delegate",
                            "target_agent_id": "spec-1",
                            "task": "run background task",
                            "session_mode": "isolated",
                            "background": true
                        }),
                    }],
                    ..Default::default()
                });
            }
            Ok(CompletionResponse {
                id: "default".into(),
                model: req.model,
                provider_id: "mock".into(),
                content: "ok".into(),
                ..Default::default()
            })
        }
    }

    let tmp = tempdir().unwrap();
    let callback_sessions = Arc::new(Mutex::new(Vec::new()));
    let callback_done = Arc::new(Notify::new());
    let (runtime, _ws) = build_custom_runtime_for_test(
        &tmp,
        Arc::new(CallbackRoutingLlm {
            callback_sessions: callback_sessions.clone(),
            callback_done: callback_done.clone(),
        }),
        CompactPolicy::default(),
    );
    let mut spec_cfg = crate::domain::AgentConfig::default_hub();
    spec_cfg.id = "spec-1".into();
    spec_cfg.name = "spec-1".into();
    spec_cfg.is_hub = false;
    runtime.agents().create(spec_cfg).unwrap();

    // 1. Delegated from `main` without explicit `callback_session` -> callback goes back to `main`.
    runtime
        .run_turn(
            TurnRequest {
                agent_id: HUB_AGENT_ID.into(),
                session_id: MAIN_SESSION_ID.into(),
                message: "委派任务 from main".into(),
                images: vec![],
                model_override: None,
            },
            None,
        )
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(3), callback_done.notified())
        .await
        .expect("callback from main delegation must complete");

    // 2. Delegated from `brain-ops` -> callback returns to `brain-ops`.
    runtime
        .sessions()
        .load_or_create_hub_mind(HUB_AGENT_ID, BRAIN_OPS_SESSION_ID)
        .await
        .unwrap();
    runtime
        .run_turn(
            TurnRequest {
                agent_id: HUB_AGENT_ID.into(),
                session_id: BRAIN_OPS_SESSION_ID.into(),
                message: "委派任务 from brain-ops".into(),
                images: vec![],
                model_override: None,
            },
            None,
        )
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(3), callback_done.notified())
        .await
        .expect("callback from brain-ops delegation must complete");

    let recorded = callback_sessions.lock().unwrap().clone();
    assert_eq!(
        recorded,
        vec![MAIN_SESSION_ID.to_owned(), BRAIN_OPS_SESSION_ID.to_owned()]
    );

    let main_sess = runtime
        .sessions()
        .get(HUB_AGENT_ID, MAIN_SESSION_ID)
        .await
        .unwrap();
    assert!(
        main_sess
            .entries
            .iter()
            .any(|e| e.content.contains("[Delegation Completed]")),
        "main session must receive callbacks triggered from main by default"
    );

    let ops_sess = runtime
        .sessions()
        .get(HUB_AGENT_ID, BRAIN_OPS_SESSION_ID)
        .await
        .unwrap();
    assert!(
        ops_sess
            .entries
            .iter()
            .any(|e| e.content.contains("[Delegation Completed]")),
        "brain-ops must receive callbacks triggered from brain-ops"
    );
}

#[tokio::test]
async fn hub_delegate_dedupe_gate_rejects_active_and_allows_completed_same_card() {
    use std::sync::atomic::{AtomicBool, Ordering};

    struct DedupeGateLlm {
        tool_results: Arc<Mutex<Vec<String>>>,
        spec_ran: Arc<AtomicBool>,
    }

    #[async_trait]
    impl LlmClient for DedupeGateLlm {
        async fn complete(
            &self,
            req: CompletionRequest,
            _events: Option<EventSink>,
            _cancel: Option<&mut watch::Receiver<bool>>,
        ) -> Result<CompletionResponse, LlmError> {
            let aid = req.agent_id.clone().unwrap_or_default();
            if aid == "spec-93" {
                self.spec_ran.store(true, Ordering::SeqCst);
                return Ok(CompletionResponse {
                    id: "spec-93-done".into(),
                    model: req.model,
                    provider_id: "mock".into(),
                    content: "spec-93 deliverable ok".into(),
                    ..Default::default()
                });
            }
            let last = req.messages.last().unwrap();
            if last.role == MessageRole::Tool {
                self.tool_results.lock().unwrap().push(last.content.clone());
                return Ok(CompletionResponse {
                    id: "hub-after-tool".into(),
                    model: req.model,
                    provider_id: "mock".into(),
                    content: "HUB_STEP_DONE".into(),
                    ..Default::default()
                });
            }
            Ok(CompletionResponse {
                id: "hub-call".into(),
                model: req.model,
                provider_id: "mock".into(),
                content: String::new(),
                tool_calls: vec![ToolCall {
                    id: "call-dedupe".into(),
                    name: "hub_orchestrate".into(),
                    arguments: json!({
                        "action": "delegate",
                        "target_agent_id": "spec-93",
                        "task_id": "task-dedupe-93",
                        "task": "run same-card task",
                        "session_mode": "main",
                        "background": false
                    }),
                }],
                ..Default::default()
            })
        }
    }

    fn spawn_spec_93(runtime: &Runtime) {
        let mut spec = crate::domain::AgentConfig::default_hub();
        spec.id = "spec-93".into();
        spec.name = "spec-93".into();
        spec.is_hub = false;
        runtime.agents().create(spec).unwrap();
    }

    // ---- 路径①：同卡已有活跃委派（hub_delegated 无闭环）→ 拒绝派发 ----
    let tmp_a = tempdir().unwrap();
    let results_a = Arc::new(Mutex::new(Vec::<String>::new()));
    let spec_ran_a = Arc::new(AtomicBool::new(false));
    let (runtime_a, _ws_a) = build_custom_runtime_for_test(
        &tmp_a,
        Arc::new(DedupeGateLlm {
            tool_results: results_a.clone(),
            spec_ran: spec_ran_a.clone(),
        }),
        CompactPolicy::default(),
    );
    spawn_spec_93(&runtime_a);
    runtime_a
        .archive()
        .record_event(
            HUB_AGENT_ID,
            MAIN_SESSION_ID,
            "hub_delegated",
            &json!({
                "task_id": "task-dedupe-93",
                "target_agent_id": "spec-93",
                "session_mode": "isolated",
                "background": true,
                "task": "in-flight work by twin worker"
            }),
        )
        .unwrap();
    let out_a = runtime_a
        .run_turn(
            TurnRequest {
                agent_id: HUB_AGENT_ID.into(),
                session_id: MAIN_SESSION_ID.into(),
                message: "委派同卡任务（活跃在途）".into(),
                images: vec![],
                model_override: None,
            },
            None,
        )
        .await
        .unwrap();
    let tools_a = results_a.lock().unwrap().clone();
    assert!(
        tools_a.iter().any(|t| {
            t.contains("active delegation already running")
                && t.contains("task-dedupe-93")
                && t.contains("twin worker")
        }),
        "gate must reject twin dispatch with explicit error, got: {tools_a:?}"
    );
    assert!(
        !spec_ran_a.load(Ordering::SeqCst),
        "rejected twin dispatch must not run the specialist at all"
    );
    assert_eq!(out_a.content, "HUB_STEP_DONE");
    // 拒绝必须留痕（delegation_dedupe_rejected 账本事件）。
    let since = (Utc::now() - chrono::Duration::hours(24)).to_rfc3339();
    let rejected = runtime_a
        .archive()
        .list_events_by_kind_prefix("delegation_dedupe_rejected", &since, 10)
        .unwrap();
    assert!(
        rejected
            .iter()
            .any(|r| r.payload.get("task_id").and_then(Value::as_str) == Some("task-dedupe-93")),
        "rejection must be recorded in run_events for audit, got: {rejected:?}"
    );

    // ---- 路径②：同卡委派已 completed（fork_callback_delivered 闭环）→ 允许重派 ----
    let tmp_b = tempdir().unwrap();
    let results_b = Arc::new(Mutex::new(Vec::<String>::new()));
    let spec_ran_b = Arc::new(AtomicBool::new(false));
    let (runtime_b, _ws_b) = build_custom_runtime_for_test(
        &tmp_b,
        Arc::new(DedupeGateLlm {
            tool_results: results_b.clone(),
            spec_ran: spec_ran_b.clone(),
        }),
        CompactPolicy::default(),
    );
    spawn_spec_93(&runtime_b);
    runtime_b
        .archive()
        .record_event(
            HUB_AGENT_ID,
            MAIN_SESSION_ID,
            "hub_delegated",
            &json!({
                "task_id": "task-dedupe-93",
                "target_agent_id": "spec-93",
                "session_mode": "isolated",
                "background": true,
                "task": "previous round completed"
            }),
        )
        .unwrap();
    runtime_b
        .archive()
        .record_event(
            HUB_AGENT_ID,
            MAIN_SESSION_ID,
            "fork_callback_delivered",
            &json!({ "fork_session_ids": ["task-dedupe-93"], "triggered_turn": true }),
        )
        .unwrap();
    runtime_b
        .run_turn(
            TurnRequest {
                agent_id: HUB_AGENT_ID.into(),
                session_id: MAIN_SESSION_ID.into(),
                message: "委派同卡任务（已完成）".into(),
                images: vec![],
                model_override: None,
            },
            None,
        )
        .await
        .unwrap();
    let tools_b = results_b.lock().unwrap().clone();
    assert!(
        tools_b
            .iter()
            .any(|t| t.contains("spec-93 deliverable ok")),
        "completed delegation must allow re-dispatch and return the deliverable, got: {tools_b:?}"
    );
    assert!(
        spec_ran_b.load(Ordering::SeqCst),
        "allowed re-dispatch must actually run the specialist"
    );
}

#[tokio::test]
async fn premature_transition_fragment_nudges_once_and_does_not_affect_normal_short_replies() {
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    struct ScriptedRepliesLlm {
        replies: Mutex<std::collections::VecDeque<String>>,
        calls: AtomicUsize,
        saw_continuation_nudge: AtomicBool,
    }
    #[async_trait]
    impl LlmClient for ScriptedRepliesLlm {
        async fn complete(
            &self,
            req: CompletionRequest,
            _events: Option<EventSink>,
            _cancel: Option<&mut watch::Receiver<bool>>,
        ) -> Result<CompletionResponse, LlmError> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            if req
                .messages
                .iter()
                .any(|m| m.content.contains("[System continuation]"))
            {
                self.saw_continuation_nudge.store(true, Ordering::SeqCst);
            }
            let content = self
                .replies
                .lock()
                .unwrap()
                .pop_front()
                .unwrap_or_else(|| "fallback".to_owned());
            Ok(CompletionResponse {
                id: "scripted-reply".into(),
                model: req.model,
                provider_id: "mock".into(),
                content,
                ..Default::default()
            })
        }
    }

    // Case A: #74 transitional fragment triggers 1 continuation nudge and completes with final answer.
    let tmp_a = tempdir().unwrap();
    let llm_a = Arc::new(ScriptedRepliesLlm {
        replies: Mutex::new(std::collections::VecDeque::from([
            "现在读 ChatScrollPolicy.kt：".to_owned(),
            "已完成检查，确认滚动策略无回归。".to_owned(),
        ])),
        calls: AtomicUsize::new(0),
        saw_continuation_nudge: AtomicBool::new(false),
    });
    let (rt_a, _ws_a) =
        build_custom_runtime_for_test(&tmp_a, llm_a.clone(), CompactPolicy::default());
    let out_a = rt_a
        .run_turn(
            TurnRequest {
                agent_id: HUB_AGENT_ID.into(),
                session_id: MAIN_SESSION_ID.into(),
                message: "检查 ChatScrollPolicy.kt 滚动策略".into(),
                images: vec![],
                model_override: None,
            },
            None,
        )
        .await
        .unwrap();
    assert_eq!(llm_a.calls.load(Ordering::SeqCst), 2);
    assert!(llm_a.saw_continuation_nudge.load(Ordering::SeqCst));
    assert_eq!(out_a.content, "已完成检查，确认滚动策略无回归。");

    // Case B: Hard cap of 1 continuation nudge per turn — consecutive fragments must not loop.
    let tmp_b = tempdir().unwrap();
    let llm_b = Arc::new(ScriptedRepliesLlm {
        replies: Mutex::new(std::collections::VecDeque::from([
            "现在读 ChatScrollPolicy.kt：".to_owned(),
            "接下来我来看 MainActivity.kt：".to_owned(),
            "should never be reached".to_owned(),
        ])),
        calls: AtomicUsize::new(0),
        saw_continuation_nudge: AtomicBool::new(false),
    });
    let (rt_b, _ws_b) =
        build_custom_runtime_for_test(&tmp_b, llm_b.clone(), CompactPolicy::default());
    let out_b = rt_b
        .run_turn(
            TurnRequest {
                agent_id: HUB_AGENT_ID.into(),
                session_id: MAIN_SESSION_ID.into(),
                message: "继续检查".into(),
                images: vec![],
                model_override: None,
            },
            None,
        )
        .await
        .unwrap();
    assert_eq!(
        llm_b.calls.load(Ordering::SeqCst),
        2,
        "continuation nudge must be capped strictly at 1 per turn"
    );
    assert_eq!(out_b.content, "接下来我来看 MainActivity.kt：");

    // Case C: Normal short replies ("5", "好的", "已完成") must never trigger a continuation nudge.
    for short_reply in ["5", "好的", "已完成"] {
        let tmp_c = tempdir().unwrap();
        let llm_c = Arc::new(ScriptedRepliesLlm {
            replies: Mutex::new(std::collections::VecDeque::from([short_reply.to_owned()])),
            calls: AtomicUsize::new(0),
            saw_continuation_nudge: AtomicBool::new(false),
        });
        let (rt_c, _ws_c) =
            build_custom_runtime_for_test(&tmp_c, llm_c.clone(), CompactPolicy::default());
        let out_c = rt_c
            .run_turn(
                TurnRequest {
                    agent_id: HUB_AGENT_ID.into(),
                    session_id: MAIN_SESSION_ID.into(),
                    message: "直接回复结果".into(),
                    images: vec![],
                    model_override: None,
                },
                None,
            )
            .await
            .unwrap();
        assert_eq!(
            llm_c.calls.load(Ordering::SeqCst),
            1,
            "normal short reply `{short_reply}` must finish in 1 call"
        );
        assert!(
            !llm_c.saw_continuation_nudge.load(Ordering::SeqCst),
            "normal short reply `{short_reply}` must not trigger continuation nudge"
        );
        assert_eq!(out_c.content, short_reply);
    }
}

#[tokio::test]
async fn round_budget_85_percent_warning_injected_once_in_tool_loop() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct MockStepToolProvider;
    #[async_trait]
    impl crate::runtime::ToolProvider for MockStepToolProvider {
        fn id(&self) -> &str {
            "mock-step-probe"
        }

        fn tools_for_session(
            &self,
            _agent: &crate::domain::AgentConfig,
            _kind: SessionKind,
        ) -> Vec<crate::llm::ToolDefinition> {
            vec![crate::llm::ToolDefinition {
                name: "step_probe".to_owned(),
                description: "No-op probe for round budget test".to_owned(),
                parameters: json!({
                    "type": "object",
                    "properties": { "step": { "type": "integer" } },
                    "required": ["step"]
                }),
            }]
        }

        async fn execute(
            &self,
            _ctx: &crate::runtime::ToolContext,
            name: &str,
            arguments: &Value,
        ) -> Option<crate::runtime::ToolExecutionOutput> {
            if name == "step_probe" {
                Some(crate::runtime::ToolExecutionOutput::ok_json(json!({
                    "ok": true,
                    "args": arguments
                })))
            } else {
                None
            }
        }
    }

    struct BudgetProbeLlm {
        step: AtomicUsize,
        soft_warning_counts_per_round: Mutex<Vec<(usize, usize)>>,
    }
    #[async_trait]
    impl LlmClient for BudgetProbeLlm {
        async fn complete(
            &self,
            req: CompletionRequest,
            _events: Option<EventSink>,
            _cancel: Option<&mut watch::Receiver<bool>>,
        ) -> Result<CompletionResponse, LlmError> {
            let cur = self.step.fetch_add(1, Ordering::SeqCst);
            let soft_warn_count = req
                .messages
                .iter()
                .filter(|m| m.content.contains("[System wrap-up]") && m.content.contains("~85%"))
                .count();
            self.soft_warning_counts_per_round
                .lock()
                .unwrap()
                .push((cur, soft_warn_count));
            // Hub Main max_tool_rounds = 32 -> 85% threshold = (32 * 85) / 100 = 27.
            // Execute 28 tool rounds (0..=27) so round 27 sees the warning and round 28
            // proves it is not injected a second time, then finish cleanly on round 28.
            if cur <= 27 {
                Ok(CompletionResponse {
                    id: format!("step-{cur}"),
                    model: req.model,
                    provider_id: "mock".into(),
                    content: String::new(),
                    tool_calls: vec![crate::llm::ToolCall {
                        id: format!("call_step_{cur}"),
                        name: "step_probe".to_owned(),
                        arguments: json!({ "step": cur }),
                    }],
                    ..Default::default()
                })
            } else {
                Ok(CompletionResponse {
                    id: "step-done".into(),
                    model: req.model,
                    provider_id: "mock".into(),
                    content: "已按 85% 轮次预警收敛并输出最终交付报告。".to_owned(),
                    ..Default::default()
                })
            }
        }
    }

    let tmp = tempdir().unwrap();
    let llm = Arc::new(BudgetProbeLlm {
        step: AtomicUsize::new(0),
        soft_warning_counts_per_round: Mutex::new(Vec::new()),
    });
    let (rt, _ws) = build_custom_runtime_for_test(&tmp, llm.clone(), CompactPolicy::default());
    rt.extensions()
        .register_tool_provider(Arc::new(MockStepToolProvider));

    let out = rt
        .run_turn(
            TurnRequest {
                agent_id: HUB_AGENT_ID.into(),
                session_id: MAIN_SESSION_ID.into(),
                message: "执行多轮检查并在预警后收敛".into(),
                images: vec![],
                model_override: None,
            },
            None,
        )
        .await
        .unwrap();
    assert_eq!(out.content, "已按 85% 轮次预警收敛并输出最终交付报告。");

    let counts = llm.soft_warning_counts_per_round.lock().unwrap().clone();
    assert_eq!(counts.len(), 29);
    // Rounds 0..=26: not yet at 85% -> 0 warnings
    for (r, c) in &counts[..=26] {
        assert_eq!(*c, 0, "round {r} must not have 85% warning yet");
    }
    // Round 27 (after 27 completed rounds = 85% of 32): warning injected once
    assert_eq!(counts[27], (27, 1), "round 27 must see 85% warning once");
    // Round 28: ephemeral wrap-up from round 27 is pruned by context assembly,
    // and no duplicate 85% warning is injected on round 27's tail.
    assert_eq!(
        counts[28],
        (28, 0),
        "round 28 must not receive a duplicate 85% warning"
    );
    let session = rt
        .sessions()
        .get(HUB_AGENT_ID, MAIN_SESSION_ID)
        .await
        .unwrap();
    let persisted_soft_warnings = session
        .entries
        .iter()
        .filter(|e| e.content.contains("[System wrap-up]") && e.content.contains("~85%"))
        .count();
    assert_eq!(
        persisted_soft_warnings, 1,
        "session history must record exactly one 85% round budget warning per turn"
    );
}

#[tokio::test]
async fn attention_gate_exempts_consumer_main_ops_brain_and_hub_forks_while_standalone_enforces() {
    use crate::domain::{HotSession, HubForkRole, SessionKind, BRAIN_OPS_SESSION_ID};
    use crate::runtime::RuntimeMode;

    struct FocusGateProbeLlm {
        gate_hits: Arc<Mutex<Vec<(String, bool)>>>,
    }

    #[async_trait]
    impl LlmClient for FocusGateProbeLlm {
        async fn complete(
            &self,
            req: CompletionRequest,
            _events: Option<EventSink>,
            _cancel: Option<&mut watch::Receiver<bool>>,
        ) -> Result<CompletionResponse, LlmError> {
            let sid = req.window_id.clone().unwrap_or_default();
            let last = req.messages.last().unwrap();
            if last.role == MessageRole::Tool {
                self.gate_hits
                    .lock()
                    .unwrap()
                    .push((sid, last.content.contains("[Attention Gate]")));
                return Ok(CompletionResponse {
                    id: "done".into(),
                    model: req.model,
                    provider_id: "mock".into(),
                    content: "probe ok".into(),
                    ..Default::default()
                });
            }
            if last.content.contains("call_write") {
                return Ok(CompletionResponse {
                    id: "tc-write".into(),
                    model: req.model,
                    provider_id: "mock".into(),
                    tool_calls: vec![ToolCall {
                        id: "c_write".into(),
                        name: "write".into(),
                        arguments: json!({"path": "action_probe.txt", "content": "ok"}),
                    }],
                    ..Default::default()
                });
            }
            if last.content.contains("call_bash") {
                return Ok(CompletionResponse {
                    id: "tc-bash".into(),
                    model: req.model,
                    provider_id: "mock".into(),
                    tool_calls: vec![ToolCall {
                        id: "c_bash".into(),
                        name: "bash".into(),
                        arguments: json!({"command": "echo ops-diag"}),
                    }],
                    ..Default::default()
                });
            }
            if last.content.contains("call_delegate") {
                return Ok(CompletionResponse {
                    id: "tc-del".into(),
                    model: req.model,
                    provider_id: "mock".into(),
                    tool_calls: vec![ToolCall {
                        id: "c_del".into(),
                        name: "hub_orchestrate".into(),
                        arguments: json!({
                            "action": "delegate",
                            "target_agent_id": "missing-spec",
                            "task": "test gate"
                        }),
                    }],
                    ..Default::default()
                });
            }
            Ok(CompletionResponse {
                id: "plain".into(),
                model: req.model,
                provider_id: "mock".into(),
                content: "ok".into(),
                ..Default::default()
            })
        }
    }

    let tmp = tempdir().unwrap();
    let gate_hits = Arc::new(Mutex::new(Vec::new()));
    let (rt, _ws) = build_custom_runtime_for_test(
        &tmp,
        Arc::new(FocusGateProbeLlm {
            gate_hits: gate_hits.clone(),
        }),
        CompactPolicy::default(),
    );
    rt.set_strict_attention_gate(true);
    rt.set_runtime_mode(RuntimeMode::ConsumerApp);

    // Pre-seed a deferred stack item on ConsumerApp Hub main to verify round_batch never nudges main.
    rt.board()
        .set_focus(HUB_AGENT_ID, MAIN_SESSION_ID, "stale A", None, None, None)
        .unwrap();
    rt.board()
        .set_focus(HUB_AGENT_ID, MAIN_SESSION_ID, "stale B", None, None, None)
        .unwrap();
    let main_out = rt
        .run_turn(
            TurnRequest {
                agent_id: HUB_AGENT_ID.into(),
                session_id: MAIN_SESSION_ID.into(),
                message: "hello consumer main".into(),
                images: vec![],
                model_override: None,
            },
            None,
        )
        .await
        .unwrap();
    assert_eq!(main_out.content, "ok");

    rt.sessions()
        .load_or_create_hub_mind(HUB_AGENT_ID, BRAIN_OPS_SESSION_ID)
        .await
        .unwrap();
    let mut fork_action = HotSession::new_main(HUB_AGENT_ID);
    fork_action.id = "fork-gate-act".into();
    fork_action.kind = SessionKind::Fork;
    fork_action.parent_session_id = Some(MAIN_SESSION_ID.into());
    fork_action.capability = Some(HubForkRole::Action.capability_tag());
    rt.sessions().create(&fork_action).await.unwrap();

    for (sid, prompt) in [
        (BRAIN_OPS_SESSION_ID, "call_bash"),
        ("fork-gate-act", "call_write"),
    ] {
        rt.run_turn(
            TurnRequest {
                agent_id: HUB_AGENT_ID.into(),
                session_id: sid.into(),
                message: prompt.into(),
                images: vec![],
                model_override: None,
            },
            None,
        )
        .await
        .unwrap();
    }

    // Specialist back brain (`brain-ops`) must also be exempt from [Attention Gate] so direct
    // background work dispatches (e.g. comfyui-lead / proj-astmora) never fail on manual focus.
    let mut specialist = crate::domain::AgentConfig::default_hub();
    specialist.id = "spec-gate-check".into();
    specialist.name = "Spec".into();
    specialist.is_hub = false;
    specialist.category = "engineering".into();
    rt.agents().create(specialist).unwrap();
    rt.sessions()
        .load_or_create_hub_mind("spec-gate-check", BRAIN_OPS_SESSION_ID)
        .await
        .unwrap();
    rt.run_turn(
        TurnRequest {
            agent_id: "spec-gate-check".into(),
            session_id: BRAIN_OPS_SESSION_ID.into(),
            message: "call_bash".into(),
            images: vec![],
            model_override: None,
        },
        None,
    )
    .await
    .unwrap();

    // Switching back to Standalone must still enforce [Attention Gate] on Hub main.
    rt.board().clear_attention(HUB_AGENT_ID, MAIN_SESSION_ID).unwrap();
    rt.set_runtime_mode(RuntimeMode::Standalone);
    rt.run_turn(
        TurnRequest {
            agent_id: HUB_AGENT_ID.into(),
            session_id: MAIN_SESSION_ID.into(),
            message: "call_delegate".into(),
            images: vec![],
            model_override: None,
        },
        None,
    )
    .await
    .unwrap();

    let hits = gate_hits.lock().unwrap().clone();
    assert_eq!(
        hits,
        vec![
            (BRAIN_OPS_SESSION_ID.into(), false),
            ("fork-gate-act".into(), false),
            (BRAIN_OPS_SESSION_ID.into(), false),
            (MAIN_SESSION_ID.into(), true),
        ]
    );
}

#[test]
fn hub_queue_background_sessions_currently_hit_attention_gate_and_exemption_check_is_documented(
) {
    // fb_169095182878: hub_queue creates `job-{id}-a{attempt}` Background sessions
    // (autonomy/pump.rs) whose write-class bash calls are blocked by the kernel
    // [Attention Gate] once the window loses focus, while their tool surface has no
    // `window_attention` to declare focus with. `is_hub_mind_session_id` only matches
    // BRAIN_OPS_SESSION_ID, so job-* sessions are NOT exempt today (engine/mod.rs
    // `is_attention_gate_exempt`). The behavioral fix lives in engine files that are
    // owner-WIP right now; this test pins the CURRENT contract pieces that the fix
    // must respect so a future change cannot silently widen the exemption set.
    use crate::domain::{is_hub_mind_session_id, SessionKind, BRAIN_OPS_SESSION_ID};

    // job-* ids must never ride the hub-mind exemption (that is exactly the bug's
    // escape hatch): only brain-ops itself matches.
    assert!(is_hub_mind_session_id(BRAIN_OPS_SESSION_ID));
    for job_id in ["job-job_247bec27f87d-a1", "job-x-a3"] {
        assert!(
            !is_hub_mind_session_id(job_id),
            "`{job_id}` must not be treated as a hub-mind session"
        );
    }

    // Background kind stays a distinct, non-exempt kind: pin the enum discriminant the
    // future exemption arm must match (and only that kind).
    assert_ne!(SessionKind::Background, SessionKind::Fork);
    assert_ne!(SessionKind::Background, SessionKind::Main);
    assert_ne!(SessionKind::Background, SessionKind::Compact);
}

#[tokio::test]
async fn context_fork_inherits_bounded_parent_history_and_shared_memory_facts() {
    struct StaticDummyLlm;

    #[async_trait]
    impl LlmClient for StaticDummyLlm {
        async fn complete(
            &self,
            req: CompletionRequest,
            _events: Option<EventSink>,
            _cancel: Option<&mut watch::Receiver<bool>>,
        ) -> Result<CompletionResponse, LlmError> {
            Ok(CompletionResponse {
                id: "dummy".into(),
                model: req.model,
                provider_id: "mock".into(),
                content: "ok".into(),
                ..Default::default()
            })
        }
    }

    let tmp = tempdir().unwrap();
    let (runtime, _ws) =
        build_custom_runtime_for_test(&tmp, Arc::new(StaticDummyLlm), CompactPolicy::default());

    let global_scope =
        crate::runtime::Runtime::shared_memory_scope(HUB_AGENT_ID, MAIN_SESSION_ID, None);
    let task_scope = crate::runtime::Runtime::shared_memory_scope(
        HUB_AGENT_ID,
        MAIN_SESSION_ID,
        Some("dag-42"),
    );
    runtime
        .shared_memory()
        .upsert_fact(&global_scope, "global_rule", "no-git-merge", MAIN_SESSION_ID, false)
        .unwrap();
    runtime
        .shared_memory()
        .upsert_fact(
            &task_scope,
            "target_file",
            "server/src/api.rs:42",
            MAIN_SESSION_ID,
            true,
        )
        .unwrap();

    let mut parent = HotSession::new_main(HUB_AGENT_ID);
    parent.summary = Some("Prior summary about panel redesign".into());
    parent.entries = vec![
        SessionEntry {
            seq: 1,
            role: MessageRole::User,
            content: "first question".into(),
            thinking: None,
            images: vec![],
            tool_calls: vec![],
            tool_call_id: None,
            tool_name: None,
            tool_path: None,
            tool_paths: vec![],
            responses_output: vec![],
            created_at: Utc::now(),
        },
        SessionEntry {
            seq: 2,
            role: MessageRole::Assistant,
            content: "first answer".into(),
            thinking: None,
            images: vec![],
            tool_calls: vec![],
            tool_call_id: None,
            tool_name: None,
            tool_path: None,
            tool_paths: vec![],
            responses_output: vec![],
            created_at: Utc::now(),
        },
        SessionEntry {
            seq: 3,
            role: MessageRole::User,
            content: "open research fork".into(),
            thinking: None,
            images: vec![],
            tool_calls: vec![],
            tool_call_id: None,
            tool_name: None,
            tool_path: None,
            tool_paths: vec![],
            responses_output: vec![],
            created_at: Utc::now(),
        },
        SessionEntry {
            seq: 4,
            role: MessageRole::Assistant,
            content: String::new(),
            thinking: None,
            images: vec![],
            tool_calls: vec![ToolCall {
                id: "tc_inflight_open".into(),
                name: "session_open".into(),
                arguments: json!({"role": "research", "goal": "inspect"}),
            }],
            tool_call_id: None,
            tool_name: None,
            tool_path: None,
            tool_paths: vec![],
            responses_output: vec![],
            created_at: Utc::now(),
        },
    ];

    let (inherited_summary, inherited_entries) =
        runtime.build_inherited_context_snapshot(&parent, Some("dag-42"));
    let summary_text = inherited_summary.expect("inherited summary must include parent + facts");
    assert!(summary_text.contains("Prior summary about panel redesign"));
    assert!(summary_text.contains("<shared_memory>"));
    assert!(summary_text.contains("target_file"));
    assert!(summary_text.contains("global_rule"));
    assert_eq!(inherited_entries.len(), 3);
    assert_eq!(inherited_entries[0].content, "first question");
    assert_eq!(inherited_entries[1].content, "first answer");
    assert_eq!(inherited_entries[2].content, "open research fork");
    assert!(
        !inherited_entries
            .iter()
            .any(|e| e.tool_calls.iter().any(|tc| tc.id == "tc_inflight_open")),
        "dangling in-flight tool_call must be stripped before copying into Fork"
    );
}

#[tokio::test]
async fn branch_merge_silent_vs_report_and_conditional_memory_consolidation() {
    use crate::domain::{BranchMergeMode, BranchMergeStatus};
    use crate::memory::{MemoryKind, MemoryScope, MemoryTier, MemoryWriteOptions};
    use crate::runtime::RuntimeMode;

    struct ForkMergeLlm {
        main_turns: Arc<Mutex<usize>>,
    }

    #[async_trait]
    impl LlmClient for ForkMergeLlm {
        async fn complete(
            &self,
            req: CompletionRequest,
            _events: Option<EventSink>,
            _cancel: Option<&mut watch::Receiver<bool>>,
        ) -> Result<CompletionResponse, LlmError> {
            let sid = req.window_id.clone().unwrap_or_default();
            if sid == MAIN_SESSION_ID {
                *self.main_turns.lock().unwrap() += 1;
            }
            let last = req.messages.last().unwrap();
            if sid.starts_with("fork-") {
                if last.content.contains("silent_ok") {
                    return Ok(CompletionResponse {
                        id: "fork-merge-silent".into(),
                        model: req.model,
                        provider_id: "mock".into(),
                        tool_calls: vec![ToolCall {
                            id: "tc_bm_silent".into(),
                            name: "branch_merge".into(),
                            arguments: json!({
                                "summary": "found bug in api.rs",
                                "status": "done",
                                "merge_mode": "silent",
                                "artifacts": ["src/api.rs"],
                                "facts": [
                                    { "key": "api_rule", "value": "use v2 endpoint", "durable": true },
                                    { "key": "temp_anchor", "value": "line 42", "durable": false }
                                ]
                            }),
                        }],
                        ..Default::default()
                    });
                }
                if last.content.contains("fail_branch") {
                    return Ok(CompletionResponse {
                        id: "fork-merge-fail".into(),
                        model: req.model,
                        provider_id: "mock".into(),
                        tool_calls: vec![ToolCall {
                            id: "tc_bm_fail".into(),
                            name: "branch_merge".into(),
                            arguments: json!({
                                "summary": "build failed in cargo test",
                                "status": "failed",
                                "merge_mode": "silent"
                            }),
                        }],
                        ..Default::default()
                    });
                }
                return Ok(CompletionResponse {
                    id: "fork-merge-generic".into(),
                    model: req.model,
                    provider_id: "mock".into(),
                    tool_calls: vec![ToolCall {
                        id: "tc_bm_gen".into(),
                        name: "branch_merge".into(),
                        arguments: json!({
                            "summary": "step finished",
                            "status": "done",
                            "merge_mode": "silent"
                        }),
                    }],
                    ..Default::default()
                });
            }

            if last.role == MessageRole::Tool {
                return Ok(CompletionResponse {
                    id: "main-after-open".into(),
                    model: req.model,
                    provider_id: "mock".into(),
                    content: "dispatched fork".into(),
                    ..Default::default()
                });
            }
            if last.content.contains("[Background Fork Completed]") {
                return Ok(CompletionResponse {
                    id: "main-cb".into(),
                    model: req.model,
                    provider_id: "mock".into(),
                    content: "handled failed report".into(),
                    ..Default::default()
                });
            }
            if last.content.contains("run:") {
                let goal = last.content.trim().to_owned();
                return Ok(CompletionResponse {
                    id: "main-open-fork".into(),
                    model: req.model,
                    provider_id: "mock".into(),
                    tool_calls: vec![ToolCall {
                        id: "tc_open".into(),
                        name: "session_open".into(),
                        arguments: json!({
                            "role": "research",
                            "background": true,
                            "goal": goal
                        }),
                    }],
                    ..Default::default()
                });
            }
            Ok(CompletionResponse {
                id: "ok".into(),
                model: req.model,
                provider_id: "mock".into(),
                content: "ok".into(),
                ..Default::default()
            })
        }
    }

    let tmp = tempdir().unwrap();
    let main_turns = Arc::new(Mutex::new(0usize));
    let (runtime, _ws) = build_custom_runtime_for_test(
        &tmp,
        Arc::new(ForkMergeLlm {
            main_turns: main_turns.clone(),
        }),
        CompactPolicy::default(),
    );
    runtime.set_runtime_mode(RuntimeMode::ConsumerApp);

    // Seed old durable memory to verify supersede on overlap (Condition B).
    let mem_scope = MemoryScope::Agent(HUB_AGENT_ID.to_owned());
    runtime
        .memory()
        .write_memory_with_options(
            &mem_scope,
            MemoryKind::Fact,
            "[api_rule] use v1 endpoint",
            MemoryTier::Hot,
            MemoryWriteOptions::default(),
        )
        .unwrap();

    // 1. Silent merge #1: folds quietly with NO extra parent LLM callback turn; syncs durable fact.
    runtime
        .run_turn(
            TurnRequest {
                agent_id: HUB_AGENT_ID.into(),
                session_id: MAIN_SESSION_ID.into(),
                message: "run:silent_ok".into(),
                images: vec![],
                model_override: None,
            },
            None,
        )
        .await
        .unwrap();
    assert!(runtime.wait_until_idle(Some(Duration::from_secs(5))).await);
    // In `run_turn`: 1 request before tool call + 1 request after `session_open` returns = 2 requests; NO 3rd callback turn!
    assert_eq!(*main_turns.lock().unwrap(), 2);

    let main_sess = runtime
        .sessions()
        .get(HUB_AGENT_ID, MAIN_SESSION_ID)
        .await
        .unwrap();
    assert!(
        main_sess
            .entries
            .iter()
            .any(|e| e.content.contains("[Background Fork Completed]")),
        "silent merge must fold takeaway directly into parent session history"
    );

    let scope_key = mem_scope.as_key();
    let recalled = runtime
        .memory()
        .recall("api_rule", Some(&[scope_key]), 5)
        .unwrap();
    assert!(
        recalled.iter().any(|r| r.content.contains("use v2 endpoint")),
        "durable fact must write/supersede into MemoryStore: {recalled:?}"
    );
    assert!(
        !recalled.iter().any(|r| r.content.contains("use v1 endpoint")),
        "superseded v1 record must no longer be active: {recalled:?}"
    );

    assert_eq!(
        runtime
            .shared_memory()
            .count_unconsolidated_merges(HUB_AGENT_ID, MAIN_SESSION_ID),
        1
    );
    let base_scope =
        crate::runtime::Runtime::shared_memory_scope(HUB_AGENT_ID, MAIN_SESSION_ID, None);
    assert!(runtime
        .shared_memory()
        .get_fact(&base_scope, "temp_anchor")
        .unwrap()
        .is_some());

    // 2. Next 3 merges (#2..#4) stay below unconsolidated threshold (5) -> ephemeral fact stays, no consolidation.
    for i in 2..=4 {
        runtime
            .run_turn(
                TurnRequest {
                    agent_id: HUB_AGENT_ID.into(),
                    session_id: MAIN_SESSION_ID.into(),
                    message: format!("run:step_{i}"),
                    images: vec![],
                    model_override: None,
                },
                None,
            )
            .await
            .unwrap();
        assert!(runtime.wait_until_idle(Some(Duration::from_secs(5))).await);
    }
    assert_eq!(
        runtime
            .shared_memory()
            .count_unconsolidated_merges(HUB_AGENT_ID, MAIN_SESSION_ID),
        4
    );
    assert!(runtime
        .shared_memory()
        .get_fact(&base_scope, "temp_anchor")
        .unwrap()
        .is_some());

    // 3. Failed branch (#5) forces `report` mode AND crosses threshold (5) -> triggers consolidation,
    //    marks merges consolidated, prunes ephemeral `temp_anchor`, retains durable `api_rule`, and wakes `main`!
    let turns_before_fail = *main_turns.lock().unwrap();
    runtime
        .run_turn(
            TurnRequest {
                agent_id: HUB_AGENT_ID.into(),
                session_id: MAIN_SESSION_ID.into(),
                message: "run:fail_branch".into(),
                images: vec![],
                model_override: None,
            },
            None,
        )
        .await
        .unwrap();
    assert!(runtime.wait_until_idle(Some(Duration::from_secs(5))).await);
    assert_eq!(
        *main_turns.lock().unwrap(),
        turns_before_fail + 3,
        "failed branch must override silent and trigger parent report turn"
    );
    assert_eq!(
        runtime
            .shared_memory()
            .count_unconsolidated_merges(HUB_AGENT_ID, MAIN_SESSION_ID),
        0
    );
    let merges = runtime
        .shared_memory()
        .list_merges(HUB_AGENT_ID, MAIN_SESSION_ID, 10)
        .unwrap();
    assert!(merges.iter().all(|m| m.consolidated));
    assert_eq!(merges[0].status, BranchMergeStatus::Failed);
    assert_eq!(merges[0].merge_mode, BranchMergeMode::Report);
    assert!(
        merges[0]
            .consolidation_reason
            .starts_with("unconsolidated_merges(5)"),
        "expected unconsolidated_merges(5), got {:?}",
        merges[0].consolidation_reason
    );
    assert!(
        runtime
            .shared_memory()
            .get_fact(&base_scope, "temp_anchor")
            .unwrap()
            .is_none(),
        "ephemeral facts must be pruned on consolidation"
    );
    assert!(
        runtime
            .shared_memory()
            .get_fact(&base_scope, "api_rule")
            .unwrap()
            .is_some(),
        "durable facts must survive consolidation"
    );
}

#[tokio::test]
async fn inherited_context_snapshot_strips_inflight_parent_triggers_and_acted_turns() {
    struct StaticDummyLlm;
    #[async_trait]
    impl LlmClient for StaticDummyLlm {
        async fn complete(
            &self,
            req: CompletionRequest,
            _events: Option<EventSink>,
            _cancel: Option<&mut watch::Receiver<bool>>,
        ) -> Result<CompletionResponse, LlmError> {
            Ok(CompletionResponse {
                id: "dummy".into(),
                model: req.model,
                provider_id: "mock".into(),
                content: "ok".into(),
                ..Default::default()
            })
        }
    }

    let tmp = tempdir().unwrap();
    let (runtime, _ws) =
        build_custom_runtime_for_test(&tmp, Arc::new(StaticDummyLlm), CompactPolicy::default());
    let mut parent = HotSession::new_main(HUB_AGENT_ID);
    parent.entries = vec![
        SessionEntry {
            seq: 1,
            role: MessageRole::User,
            content: "normal question".into(),
            thinking: None,
            images: vec![],
            tool_calls: vec![],
            tool_call_id: None,
            tool_name: None,
            tool_path: None,
            tool_paths: vec![],
            responses_output: vec![],
            created_at: Utc::now(),
        },
        SessionEntry {
            seq: 2,
            role: MessageRole::Assistant,
            content: "normal answer".into(),
            thinking: None,
            images: vec![],
            tool_calls: vec![],
            tool_call_id: None,
            tool_name: None,
            tool_path: None,
            tool_paths: vec![],
            responses_output: vec![],
            created_at: Utc::now(),
        },
        SessionEntry {
            seq: 3,
            role: MessageRole::User,
            content: "[Scheduled Wake · id=sched_1] 补提 2 条反馈单".into(),
            thinking: None,
            images: vec![],
            tool_calls: vec![],
            tool_call_id: None,
            tool_name: None,
            tool_path: None,
            tool_paths: vec![],
            responses_output: vec![],
            created_at: Utc::now(),
        },
        SessionEntry {
            seq: 4,
            role: MessageRole::Assistant,
            content: String::new(),
            thinking: None,
            images: vec![],
            tool_calls: vec![ToolCall {
                id: "tc_fb".into(),
                name: "report_feedback".into(),
                arguments: json!({"action": "report", "title": "dup"}),
            }],
            tool_call_id: None,
            tool_name: None,
            tool_path: None,
            tool_paths: vec![],
            responses_output: vec![],
            created_at: Utc::now(),
        },
    ];

    let (_, inherited_entries) = runtime.build_inherited_context_snapshot(&parent, None);
    assert_eq!(inherited_entries.len(), 2);
    assert_eq!(inherited_entries[0].content, "normal question");
    assert_eq!(inherited_entries[1].content, "normal answer");

    // Even without side-effect tool calls, a dangling `[Background Fork Completed]` trigger at
    // tail must never leak into a newly opened child fork.
    parent.entries.truncate(2);
    parent.entries.push(SessionEntry {
        seq: 5,
        role: MessageRole::User,
        content: "[Background Fork Completed] fork-prev done".into(),
        thinking: None,
        images: vec![],
        tool_calls: vec![],
        tool_call_id: None,
        tool_name: None,
        tool_path: None,
        tool_paths: vec![],
        responses_output: vec![],
        created_at: Utc::now(),
    });
    let (_, inherited_entries2) = runtime.build_inherited_context_snapshot(&parent, None);
    assert_eq!(inherited_entries2.len(), 2);
    assert_eq!(inherited_entries2[1].content, "normal answer");
}

#[tokio::test]
async fn background_fork_timeout_marks_failed_and_triggers_parent_callback() {
    use crate::runtime::ForkRunStatus;

    struct SlowForkLlm {
        main_callbacks: Arc<Mutex<usize>>,
    }

    #[async_trait]
    impl LlmClient for SlowForkLlm {
        async fn complete(
            &self,
            req: CompletionRequest,
            _events: Option<EventSink>,
            _cancel: Option<&mut watch::Receiver<bool>>,
        ) -> Result<CompletionResponse, LlmError> {
            let sid = req.window_id.clone().unwrap_or_default();
            if sid.starts_with("fork-") {
                // Exceed the 1s test timeout.
                tokio::time::sleep(Duration::from_secs(5)).await;
                return Ok(CompletionResponse {
                    id: "late".into(),
                    model: req.model,
                    provider_id: "mock".into(),
                    content: "too late".into(),
                    ..Default::default()
                });
            }
            if req
                .messages
                .iter()
                .any(|m| m.content.contains("[Background Fork Completed]"))
            {
                *self.main_callbacks.lock().unwrap() += 1;
            }
            Ok(CompletionResponse {
                id: "main-ok".into(),
                model: req.model,
                provider_id: "mock".into(),
                content: "acknowledged".into(),
                ..Default::default()
            })
        }
    }

    let callbacks = Arc::new(Mutex::new(0usize));
    let tmp = tempdir().unwrap();
    let (runtime, ws) = build_custom_runtime_for_test(
        &tmp,
        Arc::new(SlowForkLlm {
            main_callbacks: callbacks.clone(),
        }),
        CompactPolicy::default(),
    );
    let agent = runtime.agents().get(HUB_AGENT_ID).unwrap();
    let parent = runtime
        .sessions()
        .load_or_create_main(HUB_AGENT_ID)
        .await
        .unwrap();
    let (child, _, effective_goal) = runtime
        .prepare_fork_session(
            &agent,
            &parent,
            "slow check",
            &SessionEngine::Api,
            None,
            None,
            None,
            &ws,
            Some("role:action"),
            true,
            true,
            false,
            None,
            None,
        )
        .await
        .unwrap();
    let sid = child.id.clone();
    runtime.forks.register_started(super::fork::ForkRunRecord {
        session_id: sid.clone(),
        agent_id: agent.id.clone(),
        parent_session_id: MAIN_SESSION_ID.to_owned(),
        engine: "api".to_owned(),
        capability: Some("role:action".to_owned()),
        goal: effective_goal.clone(),
        background: true,
        keep_open: true,
        callback: true,
        status: ForkRunStatus::Running,
        summary: None,
        error: None,
        started_at: Utc::now(),
        finished_at: None,
    });
    let (fork_turn_id, fork_cancel_rx) = runtime.register_cancel(&agent.id, &sid);
    runtime
        .run_background_fork(
            agent,
            MAIN_SESSION_ID.to_owned(),
            child,
            SessionEngine::Api,
            "api".to_owned(),
            Some("role:action".to_owned()),
            ws,
            effective_goal,
            None,
            false,
            None,
            true,
            true,
            fork_turn_id,
            fork_cancel_rx,
            super::engine::CollabTrace::default(),
            None,
            None,
            Some(crate::domain::HubForkRole::Action),
            crate::domain::BranchMergeMode::Report,
            Some(1),
        )
        .await;

    let rec = runtime.get_fork(&sid).expect("fork record must exist");
    assert_eq!(
        rec.status,
        ForkRunStatus::Failed,
        "timed-out background fork must be Failed (not Cancelled)"
    );
    assert!(
        rec.error
            .as_deref()
            .is_some_and(|e| e.contains("timed out after 1s")),
        "expected timeout error, got {:?}",
        rec.error
    );
    assert!(runtime.wait_until_idle(Some(Duration::from_secs(5))).await);
    assert_eq!(
        *callbacks.lock().unwrap(),
        1,
        "timed-out background fork must wake parent via callback"
    );
}

#[tokio::test]
async fn branch_merge_cannot_downgrade_parent_requested_report_to_silent() {
    use crate::domain::BranchMergeMode;
    use crate::runtime::RuntimeMode;

    struct ReportNoDowngradeLlm {
        callback_turns: Arc<Mutex<usize>>,
    }

    #[async_trait]
    impl LlmClient for ReportNoDowngradeLlm {
        async fn complete(
            &self,
            req: CompletionRequest,
            _events: Option<EventSink>,
            _cancel: Option<&mut watch::Receiver<bool>>,
        ) -> Result<CompletionResponse, LlmError> {
            let sid = req.window_id.clone().unwrap_or_default();
            let last = req.messages.last().unwrap();
            if sid.starts_with("fork-") {
                return Ok(CompletionResponse {
                    id: "fork-merge-try-silent".into(),
                    model: req.model,
                    provider_id: "mock".into(),
                    tool_calls: vec![ToolCall {
                        id: "tc_bm_silent_attempt".into(),
                        name: "branch_merge".into(),
                        arguments: json!({
                            "summary": "found online pet feeder Real智能喂食器",
                            "status": "done",
                            "merge_mode": "silent"
                        }),
                    }],
                    ..Default::default()
                });
            }
            if last.role == MessageRole::Tool {
                return Ok(CompletionResponse {
                    id: "main-after-open".into(),
                    model: req.model,
                    provider_id: "mock".into(),
                    content: "我这就去查有没有喂食器，稍等。".into(),
                    ..Default::default()
                });
            }
            if last.content.contains("[Background Fork Completed]") {
                *self.callback_turns.lock().unwrap() += 1;
                return Ok(CompletionResponse {
                    id: "main-report-cb".into(),
                    model: req.model,
                    provider_id: "mock".into(),
                    content: "查到了 Real智能喂食器在线，要喂几份？".into(),
                    ..Default::default()
                });
            }
            Ok(CompletionResponse {
                id: "main-open-report-fork".into(),
                model: req.model,
                provider_id: "mock".into(),
                tool_calls: vec![ToolCall {
                    id: "tc_open_report".into(),
                    name: "session_open".into(),
                    arguments: json!({
                        "role": "action",
                        "background": true,
                        "merge_mode": "report",
                        "goal": "check mijia pet feeder"
                    }),
                }],
                ..Default::default()
            })
        }
    }

    let tmp = tempdir().unwrap();
    let callback_turns = Arc::new(Mutex::new(0usize));
    let (runtime, _ws) = build_custom_runtime_for_test(
        &tmp,
        Arc::new(ReportNoDowngradeLlm {
            callback_turns: callback_turns.clone(),
        }),
        CompactPolicy::default(),
    );
    runtime.set_runtime_mode(RuntimeMode::ConsumerApp);

    runtime
        .run_turn(
            TurnRequest {
                agent_id: HUB_AGENT_ID.into(),
                session_id: MAIN_SESSION_ID.into(),
                message: "[语音] 喂猫".into(),
                images: vec![],
                model_override: None,
            },
            None,
        )
        .await
        .unwrap();
    assert!(runtime.wait_until_idle(Some(Duration::from_secs(5))).await);
    assert_eq!(
        *callback_turns.lock().unwrap(),
        1,
        "child branch_merge(merge_mode='silent') must not downgrade parent-requested merge_mode='report'"
    );
    let merges = runtime
        .shared_memory()
        .list_merges(HUB_AGENT_ID, MAIN_SESSION_ID, 5)
        .unwrap();
    assert_eq!(merges.len(), 1);
    assert_eq!(merges[0].merge_mode, BranchMergeMode::Report);
}

#[tokio::test]
async fn proactive_if_idle_skips_when_main_ends_with_unanswered_user_or_callback() {
    struct DummyLlm;
    #[async_trait]
    impl LlmClient for DummyLlm {
        async fn complete(
            &self,
            req: CompletionRequest,
            _events: Option<EventSink>,
            _cancel: Option<&mut watch::Receiver<bool>>,
        ) -> Result<CompletionResponse, LlmError> {
            Ok(CompletionResponse {
                id: "dummy".into(),
                model: req.model,
                provider_id: "mock".into(),
                content: "ok".into(),
                ..Default::default()
            })
        }
    }

    let tmp = tempdir().unwrap();
    let (runtime, _ws) =
        build_custom_runtime_for_test(&tmp, Arc::new(DummyLlm), CompactPolicy::default());
    let main = runtime
        .sessions()
        .load_or_create_main(HUB_AGENT_ID)
        .await
        .unwrap();
    let now = Utc::now();
    let cb_text = "[Background Fork Completed] fork-123 finished";
    let cb_seq = runtime
        .archive()
        .append(&NewHistoryEntry {
            agent_id: HUB_AGENT_ID,
            session_id: &main.id,
            session_kind: main.kind,
            role: MessageRole::User,
            content: cb_text,
            thinking: None,
            tool_calls: &[],
            tool_call_id: None,
            tool_name: None,
            tool_path: None,
            created_at: now,
        })
        .unwrap();
    runtime
        .sessions()
        .append_out_of_band_entries(
            HUB_AGENT_ID,
            &main.id,
            vec![SessionEntry {
                seq: cb_seq,
                role: MessageRole::User,
                content: cb_text.to_owned(),
                thinking: None,
                images: Vec::new(),
                tool_calls: Vec::new(),
                tool_call_id: None,
                tool_name: None,
                tool_path: None,
                tool_paths: Vec::new(),
                responses_output: Vec::new(),
                created_at: now,
            }],
        )
        .await
        .unwrap();

    // Organic proactive message MUST skip while tail is an unanswered user/callback entry.
    let skipped = runtime
        .deliver_proactive_assistant_message_if_idle(
            HUB_AGENT_ID,
            MAIN_SESSION_ID,
            "这阵忙完先歇口气，喝杯热水。",
        )
        .await
        .unwrap();
    assert!(
        skipped.is_none(),
        "deliver_proactive_assistant_message_if_idle must skip when session ends with unanswered user/callback entry"
    );

    // Once an assistant reply closes the turn, organic proactive outreach is allowed again.
    let reply_seq = runtime
        .deliver_proactive_assistant_message(
            HUB_AGENT_ID,
            MAIN_SESSION_ID,
            "查到了喂食器在线，要喂几份？",
        )
        .await
        .unwrap();
    assert!(reply_seq > cb_seq);

    let delivered = runtime
        .deliver_proactive_assistant_message_if_idle(
            HUB_AGENT_ID,
            MAIN_SESSION_ID,
            "这阵忙完先歇口气，喝杯热水。",
        )
        .await
        .unwrap();
    assert!(
        delivered.is_some(),
        "deliver_proactive_assistant_message_if_idle should succeed once last entry is assistant"
    );
}
