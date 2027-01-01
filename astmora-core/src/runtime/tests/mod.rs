#![allow(unused_imports)]
mod compact_and_recovery;
mod background_forks;
mod scheduling_and_triggers;
mod foundry_and_delegation;
mod collab_routing;
mod mcp_and_acp_core;
mod acp_rehydration_and_switching;
mod tools_and_security;
mod policy_hooks_and_board;
mod remote_routing_and_worktrees;
mod context_and_pruning;
mod memory_and_distill;
mod acp_persistence_and_ceiling;
mod freehand_and_plugins;
mod fork_reuse;
mod compact_circuit_breaker;
use compact_circuit_breaker::{last_tool_json, ForkReuseMockLlm};
use fork_reuse::ceiling_usage;
mod hub_mind_and_delegation;
mod context_fork_and_branch_merge;
mod suite_19;
mod suite_20;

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


pub(super) fn dev_fixture_capabilities() -> CapabilityRegistry {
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

pub(super) struct ScriptedLlm {
    pub(super) responses: Mutex<VecDeque<CompletionResponse>>,
}

impl ScriptedLlm {
    pub(super) fn new(responses: Vec<CompletionResponse>) -> Self {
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
pub(super) struct CompactAwareMockLlm {
    pub(super) compact_entered: Arc<Notify>,
    pub(super) allow_compact_finish: Arc<Notify>,
    pub(super) saw_compact_pack_prompt: Arc<Mutex<bool>>,
    pub(super) compact_step: Arc<Mutex<usize>>,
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

pub(super) fn real_capabilities_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("capabilities")
}

pub(super) fn build_custom_runtime_for_test(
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

