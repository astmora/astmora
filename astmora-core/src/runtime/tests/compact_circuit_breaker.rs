#![allow(unused_imports)]
use super::*;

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
    use crate::runtime::{ApprovalDecision, SecurityPolicy};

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

pub(super) struct ForkReuseMockLlm {
    pub(super) recorded: Arc<Mutex<Vec<CompletionRequest>>>,
    handler: Box<dyn Fn(usize, &CompletionRequest) -> CompletionResponse + Send + Sync>,
}

impl ForkReuseMockLlm {
    pub(super) fn new(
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

pub(super) fn last_tool_json(req: &CompletionRequest) -> Option<Value> {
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

