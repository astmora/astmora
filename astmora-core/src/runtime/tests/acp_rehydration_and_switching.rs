#![allow(unused_imports)]
use super::*;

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

    runtime.set_tool_surface(crate::runtime::ToolSurfaceMode::Full);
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
    runtime.set_tool_surface(crate::runtime::ToolSurfaceMode::Lean);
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

