#![allow(unused_imports)]
use super::*;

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
            crate::runtime::engine::CollabTrace::default(),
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

pub(super) fn ceiling_usage(completion_tokens: u32) -> Option<crate::llm::TokenUsage> {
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

