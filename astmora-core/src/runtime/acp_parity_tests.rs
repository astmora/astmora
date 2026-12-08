//! ACP-engine parity for the intelligence hub: bootstrap prompt role text and MCP bridge tools
//! must match what the API engine assembles, without widening any agent's authorization.

use std::sync::Arc;

use async_trait::async_trait;
use serde_json::{json, Value};
use tempfile::tempdir;
use tokio::sync::watch;

use crate::{
    capability::CapabilityRegistry,
    domain::{
        AgentStore, ArchiveStore, DataPaths, HotSession, HubTaskStore, SessionKind, SessionStore,
        HUB_AGENT_ID, MAIN_SESSION_ID,
    },
    llm::{AcpRuntime, CompletionRequest, CompletionResponse, EventSink, LlmClient, LlmError},
    memory::MemoryStore,
};

use super::{
    engine::RuntimeMode,
    prompt::{render_agent_role_section, ACP_HUB_ENGINE_ADAPTER_NOTE, HUB_MAIN_SESSION_DISCIPLINE},
    CompactPolicy, McpBridgeContext, McpBridgeResponse, Runtime,
};

const PLAIN_AGENT_ID: &str = "plain-helper";

struct NoopLlm;

#[async_trait]
impl LlmClient for NoopLlm {
    async fn complete(
        &self,
        req: CompletionRequest,
        _events: Option<EventSink>,
        _cancel: Option<&mut watch::Receiver<bool>>,
    ) -> Result<CompletionResponse, LlmError> {
        Ok(CompletionResponse {
            id: "noop".into(),
            model: req.model.clone(),
            provider_id: "mock".into(),
            content: "done".into(),
            ..Default::default()
        })
    }
}

async fn runtime_with_hub_and_plain_agent(tmp: &std::path::Path) -> Runtime {
    let paths = DataPaths::from_data_dir(tmp.join(".data"));
    let agents = AgentStore::new(paths.clone());
    agents.ensure_hub_bootstrapped().unwrap();
    let mut plain = agents.get(HUB_AGENT_ID).unwrap();
    plain.id = PLAIN_AGENT_ID.into();
    plain.name = "Plain Helper".into();
    plain.description = "general helper".into();
    plain.is_hub = false;
    plain.category = "office".into();
    agents.create(plain).unwrap();
    let sessions = SessionStore::new(paths.clone());
    sessions.load_or_create_main(HUB_AGENT_ID).await.unwrap();
    sessions.load_or_create_main(PLAIN_AGENT_ID).await.unwrap();
    Runtime::with_custom_client(
        Arc::new(NoopLlm),
        AcpRuntime::default(),
        "mock",
        agents,
        sessions,
        ArchiveStore::open(paths.db_path()).unwrap(),
        MemoryStore::open(paths.clone()).unwrap(),
        HubTaskStore::open(paths.clone()).unwrap(),
        CapabilityRegistry::new(tmp.join("caps")),
        CompactPolicy::default(),
        tmp,
    )
}

async fn bridge_tool_names(runtime: &Runtime, agent_id: &str) -> Vec<String> {
    let resp = runtime
        .handle_mcp_bridge_request(
            agent_id,
            None,
            &json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"}),
        )
        .await;
    let McpBridgeResponse::Ok(body) = resp else {
        panic!("expected Ok from tools/list, got {resp:?}");
    };
    body["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|t| t["name"].as_str().map(ToOwned::to_owned))
        .collect()
}

async fn bridge_call(runtime: &Runtime, agent_id: &str, name: &str, args: Value) -> Value {
    bridge_call_in_session(runtime, agent_id, None, name, args).await
}

async fn bridge_call_in_session(
    runtime: &Runtime,
    agent_id: &str,
    session_id: Option<&str>,
    name: &str,
    args: Value,
) -> Value {
    let ctx = McpBridgeContext {
        session_id: session_id.map(str::to_owned),
        ..McpBridgeContext::default()
    };
    let resp = runtime
        .handle_mcp_bridge_request_with_context(
            agent_id,
            None,
            &json!({
                "jsonrpc": "2.0",
                "id": 7,
                "method": "tools/call",
                "params": { "name": name, "arguments": args }
            }),
            &ctx,
        )
        .await;
    let McpBridgeResponse::Ok(body) = resp else {
        panic!("expected Ok from tools/call, got {resp:?}");
    };
    body
}

fn listed_server_ids(body: &Value) -> Vec<String> {
    let text = body["result"]["content"][0]["text"].as_str().unwrap();
    let parsed: Value = serde_json::from_str(text).unwrap();
    parsed["servers"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|server| server["mcp_id"].as_str().map(str::to_owned))
        .collect()
}

#[tokio::test]
async fn hub_acp_bootstrap_reuses_api_role_manual_with_acp_adapter_note() {
    let tmp = tempdir().unwrap();
    let runtime = runtime_with_hub_and_plain_agent(tmp.path()).await;
    let hub = runtime.agents().get(HUB_AGENT_ID).unwrap();
    let session = HotSession::new_main(HUB_AGENT_ID);

    let role = render_agent_role_section(&hub, &session, RuntimeMode::Standalone, true);
    assert!(role.contains("核心定位红线"), "unexpected hub role: {role}");

    let api_ctx = runtime
        .inspect_session_context(HUB_AGENT_ID, MAIN_SESSION_ID)
        .await
        .unwrap();
    assert!(
        api_ctx.system_prompt.contains(&role),
        "API system prompt must embed the shared role section"
    );

    let acp_prompt = runtime
        .context()
        .build_acp_bootstrap_prompt(&hub, &session, "claude-code", "盘点一下系统", None)
        .unwrap();
    assert!(
        acp_prompt.contains(&role),
        "ACP bootstrap must embed the same role section"
    );
    assert!(acp_prompt.contains(HUB_MAIN_SESSION_DISCIPLINE));
    assert!(acp_prompt.contains(ACP_HUB_ENGINE_ADAPTER_NOTE));
    assert!(acp_prompt.contains("list_host"));
    assert!(acp_prompt.contains("call_host"));
    assert!(acp_prompt.contains("- agent_id: intelligence-hub"));
    assert!(acp_prompt.contains("- engine: acp:claude-code"));
    assert!(acp_prompt.trim_end().ends_with("盘点一下系统"));

    let plain = runtime.agents().get(PLAIN_AGENT_ID).unwrap();
    let plain_prompt = runtime
        .context()
        .build_acp_bootstrap_prompt(
            &plain,
            &HotSession::new_main(PLAIN_AGENT_ID),
            "claude-code",
            "hi",
            None,
        )
        .unwrap();
    assert!(plain_prompt.contains("- name: Plain Helper"));
    assert!(!plain_prompt.contains("核心定位红线"));
    assert!(!plain_prompt.contains("ACP Engine Adapter"));
}

#[tokio::test]
async fn bridge_tools_list_stays_short_and_catalog_discloses_host_tools() {
    let tmp = tempdir().unwrap();
    let runtime = runtime_with_hub_and_plain_agent(tmp.path()).await;

    let hub_tools = bridge_tool_names(&runtime, HUB_AGENT_ID).await;
    assert_eq!(
        hub_tools,
        ["memory_recall", "memory_write", "schedule", "mcp_call"],
        "ACP tools/list must stay on the short catalog: {hub_tools:?}"
    );

    let listed = bridge_call(
        &runtime,
        HUB_AGENT_ID,
        "mcp_call",
        json!({"action": "list_host"}),
    )
    .await;
    assert_eq!(listed["result"]["isError"], false, "{listed}");
    let text = listed["result"]["content"][0]["text"].as_str().unwrap();
    let body: Value = serde_json::from_str(text).unwrap();
    let names: Vec<&str> = body["tools"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|tool| tool["name"].as_str())
        .collect();
    for expected in ["agent_foundry", "hub_orchestrate", "capability_registry"] {
        assert!(names.contains(&expected), "catalog missing {expected}: {names:?}");
    }
    assert!(
        body["tools"]
            .as_array()
            .unwrap()
            .iter()
            .all(|tool| tool.get("parameters").is_none()),
        "list_host must not include schemas: {text}"
    );
    // Each entry carries a compact parameter signature so ACP agents skip the
    // `describe_host` round-trip for common tools.
    let with_hints = body["tools"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|tool| {
            tool.get("params_hint")
                .and_then(Value::as_str)
                .is_some_and(|h| !h.trim().is_empty())
        })
        .count();
    assert!(
        with_hints >= 3,
        "list_host must attach compact params_hint entries: {text}"
    );

    let hint = body["tools"]
        .as_array()
        .unwrap()
        .iter()
        .find(|tool| tool["name"] == "hub_session_list")
        .map(|tool| tool["params_hint"].as_str().unwrap().to_owned());
    let catalog_names: Vec<&str> = body["tools"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|tool| tool["name"].as_str())
        .collect();
    assert!(
        catalog_names.contains(&"hub_session_list"),
        "catalog must list hub_session_list for the params_hint assertion: {text}"
    );
    assert!(
        hint.as_deref().is_some_and(|h| h.contains("agent_id")
            && h.contains("limit")
            && h.contains("active_only")),
        "hub_session_list params_hint must disclose agent_id/limit/active_only: {text}"
    );

    let described = bridge_call(
        &runtime,
        HUB_AGENT_ID,
        "mcp_call",
        json!({"action": "describe_host", "tool_name": "agent_foundry"}),
    )
    .await;
    assert_eq!(described["result"]["isError"], false, "{described}");
    let described_text = described["result"]["content"][0]["text"].as_str().unwrap();
    assert!(described_text.contains("parameters"), "{described_text}");

    let plain = bridge_call(
        &runtime,
        PLAIN_AGENT_ID,
        "mcp_call",
        json!({"action": "list_host"}),
    )
    .await;
    let plain_text = plain["result"]["content"][0]["text"].as_str().unwrap();
    assert!(
        !plain_text.contains("agent_foundry"),
        "non-hub catalog must hide hub tools: {plain_text}"
    );
}

#[tokio::test]
async fn bridge_catalog_scopes_plugin_servers_by_session_capability() {
    let tmp = tempdir().unwrap();
    let runtime = runtime_with_hub_and_plain_agent(tmp.path()).await;
    let paths = runtime.agents.paths().clone();
    let now = chrono::Utc::now();
    for (id, plugin_id, url, description) in [
        (
            "global-mcp",
            None,
            "https://global.example/mcp",
            "global",
        ),
        (
            "research-mcp",
            Some("research".to_owned()),
            "https://research.example/mcp",
            "research only",
        ),
        (
            "coding-mcp",
            Some("coding".to_owned()),
            "https://coding.example/mcp",
            "coding only",
        ),
    ] {
        crate::capability::connect_mcp_server(
            &paths,
            &runtime.capabilities,
            crate::capability::McpServerSpec {
                id: id.into(),
                transport: crate::capability::McpTransport::Http,
                description: description.into(),
                command: None,
                args: vec![],
                url: Some(url.into()),
                env_keys: vec![],
                plugin_id,
                enabled: true,
                updated_at: now,
            },
        )
        .unwrap();
    }

    let mut research = HotSession::new_main(HUB_AGENT_ID);
    research.id = "research-window".into();
    research.kind = SessionKind::Fork;
    research.capability = Some("research[web-search]".into());
    runtime.sessions.create(&research).await.unwrap();

    let scoped = bridge_call_in_session(
        &runtime,
        HUB_AGENT_ID,
        Some("research-window"),
        "mcp_call",
        json!({"action": "list_servers"}),
    )
    .await;
    assert_eq!(scoped["result"]["isError"], false, "{scoped}");
    let scoped_ids = listed_server_ids(&scoped);
    assert!(
        scoped_ids.iter().any(|id| id == "global-mcp"),
        "global servers stay visible: {scoped_ids:?}"
    );
    assert!(
        scoped_ids.iter().any(|id| id == "research-mcp"),
        "mounted capability stays visible: {scoped_ids:?}"
    );
    assert!(
        !scoped_ids.iter().any(|id| id == "coding-mcp"),
        "another capability's server must stay hidden: {scoped_ids:?}"
    );

    let open = bridge_call(
        &runtime,
        HUB_AGENT_ID,
        "mcp_call",
        json!({"action": "list_servers"}),
    )
    .await;
    assert_eq!(open["result"]["isError"], false, "{open}");
    let open_ids = listed_server_ids(&open);
    for expected in ["global-mcp", "research-mcp", "coding-mcp"] {
        assert!(
            open_ids.iter().any(|id| id == expected),
            "hub main session must still see {expected}: {open_ids:?}"
        );
    }
}

#[tokio::test]
async fn bridge_tools_call_dispatches_parity_tools_and_rejects_unauthorized() {
    let tmp = tempdir().unwrap();
    let runtime = runtime_with_hub_and_plain_agent(tmp.path()).await;

    // Hub meta-tool goes through the API `dispatch_tool` pipeline.
    let listed = bridge_call(
        &runtime,
        HUB_AGENT_ID,
        "agent_foundry",
        json!({"action": "list"}),
    )
    .await;
    assert_eq!(
        listed["result"]["isError"], false,
        "agent_foundry list failed: {listed}"
    );
    let text = listed["result"]["content"][0]["text"].as_str().unwrap();
    assert!(
        text.contains(PLAIN_AGENT_ID),
        "agent list should include {PLAIN_AGENT_ID}: {text}"
    );

    // Non-hub agents cannot borrow the bridge to reach hub-only tools.
    for tool in ["agent_foundry", "hub_orchestrate"] {
        let denied = bridge_call(&runtime, PLAIN_AGENT_ID, tool, json!({"action": "list"})).await;
        assert_eq!(
            denied["result"]["isError"], true,
            "{tool} must be denied: {denied}"
        );
        let msg = denied["result"]["content"][0]["text"].as_str().unwrap();
        assert!(msg.contains("unsupported Astmora MCP bridge tool"), "{msg}");
    }

    // Engine-native workspace tools stay unavailable outside Brain/Hands split mode.
    let bash = bridge_call(&runtime, HUB_AGENT_ID, "bash", json!({"command": "env"})).await;
    assert_eq!(
        bash["result"]["isError"], true,
        "bash must be denied: {bash}"
    );

    // Unknown tools are rejected as before.
    let unknown = bridge_call(&runtime, HUB_AGENT_ID, "definitely_not_a_tool", json!({})).await;
    assert_eq!(unknown["result"]["isError"], true);
}

#[tokio::test]
async fn bridge_enforces_readonly_context_supports_nested_hands_args_and_raw_read() {
    let tmp = tempdir().unwrap();
    let runtime = runtime_with_hub_and_plain_agent(tmp.path()).await;
    std::fs::write(tmp.path().join("sample.txt"), "L1: literal\nsecond line\nthird line\n")
        .unwrap();

    // Non-split tools/list must NOT advertise hands fallback actions (`read`, `bash`, ...).
    let same_machine = runtime
        .handle_mcp_bridge_request_with_context(
            HUB_AGENT_ID,
            None,
            &json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"}),
            &McpBridgeContext::from_query_full(Some("main"), None, false),
        )
        .await;
    let McpBridgeResponse::Ok(same_body) = same_machine else {
        panic!("expected Ok");
    };
    let same_actions: Vec<&str> = same_body["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["name"] == "mcp_call")
        .unwrap()["inputSchema"]["properties"]["action"]["enum"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(Value::as_str)
        .collect();
    assert!(!same_actions.contains(&"read"));
    assert!(!same_actions.contains(&"bash"));

    // Split + read-only tools/list advertises read/glob/grep, hides write/bash/call_tool.
    let ro_split_ctx = McpBridgeContext::from_query_str(Some("session=main&hands=local&ro=1"));
    assert!(ro_split_ctx.read_only);
    let ro_list = runtime
        .handle_mcp_bridge_request_with_context(
            HUB_AGENT_ID,
            None,
            &json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"}),
            &ro_split_ctx,
        )
        .await;
    let McpBridgeResponse::Ok(ro_body) = ro_list else {
        panic!("expected Ok");
    };
    let ro_actions: Vec<&str> = ro_body["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["name"] == "mcp_call")
        .unwrap()["inputSchema"]["properties"]["action"]["enum"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(Value::as_str)
        .collect();
    assert!(ro_actions.contains(&"read"));
    assert!(!ro_actions.contains(&"write"));
    assert!(!ro_actions.contains(&"bash"));
    assert!(!ro_actions.contains(&"call_tool"));

    // Raw read returns exact file text without `L1:` prefixes, and supports nested `arguments`.
    let raw_read = runtime
        .handle_mcp_bridge_request_with_context(
            HUB_AGENT_ID,
            None,
            &json!({
                "jsonrpc": "2.0",
                "id": 3,
                "method": "tools/call",
                "params": {
                    "name": "mcp_call",
                    "arguments": {
                        "action": "read",
                        "arguments": { "path": "sample.txt", "raw": true, "limit": 2 }
                    }
                }
            }),
            &ro_split_ctx,
        )
        .await;
    let McpBridgeResponse::Ok(raw_body) = raw_read else {
        panic!("expected Ok");
    };
    assert_eq!(raw_body["result"]["isError"], false, "{raw_body}");
    let parsed: Value =
        serde_json::from_str(raw_body["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(parsed["raw"], true);
    assert_eq!(parsed["content"], "L1: literal\nsecond line\n");

    // Mutating calls are rejected in read-only context across direct tools and `mcp_call`.
    for (tool, args) in [
        ("write", json!({"path": "blocked.txt", "content": "x"})),
        ("bash", json!({"command": "echo nope"})),
        ("memory_write", json!({"kind": "fact", "content": "blocked"})),
        (
            "mcp_call",
            json!({"action": "bash", "arguments": {"command": "echo nope"}}),
        ),
        (
            "mcp_call",
            json!({"action": "call_tool", "mcp_id": "any", "tool_name": "run"}),
        ),
        (
            "mcp_call",
            json!({"action": "call_host", "tool_name": "agent_foundry", "arguments": {"action": "create"}}),
        ),
    ] {
        let resp = runtime
            .handle_mcp_bridge_request_with_context(
                HUB_AGENT_ID,
                None,
                &json!({
                    "jsonrpc": "2.0",
                    "id": 4,
                    "method": "tools/call",
                    "params": { "name": tool, "arguments": args }
                }),
                &ro_split_ctx,
            )
            .await;
        let McpBridgeResponse::Ok(body) = resp else {
            panic!("expected Ok error envelope for {tool}");
        };
        assert_eq!(
            body["result"]["isError"], true,
            "{tool} must be rejected in read-only mode: {body}"
        );
    }
}

#[tokio::test]
async fn external_plugin_prefix_scoping_and_non_hub_acp_prompt_directory() {
    let tmp = tempdir().unwrap();
    let runtime = runtime_with_hub_and_plain_agent(tmp.path()).await;
    let paths = runtime.agents.paths().clone();
    let now = chrono::Utc::now();

    // Mount both `coding` and `research` plugins on Hub so both pass `agent.has_plugin(...)`.
    let mut hub = runtime.agents().get(HUB_AGENT_ID).unwrap();
    hub.plugins.push("coding".into());
    hub.plugins.push("research".into());
    runtime.agents().save(&hub).unwrap();

    // Register a plugin-* external MCP server with `plugin_id: None` (legacy external.rs shape)
    // and a global server so both scoping and non-hub ACP prompt rendering are verified.
    for (id, plugin_id, desc) in [
        ("global-tools", None, "global helper tools"),
        ("plugin-coding", None, "external coding plugin"),
        ("plugin-research", Some("research".to_owned()), "external research plugin"),
    ] {
        crate::capability::connect_mcp_server(
            &paths,
            &runtime.capabilities,
            crate::capability::McpServerSpec {
                id: id.into(),
                transport: crate::capability::McpTransport::Http,
                description: desc.into(),
                command: None,
                args: vec![],
                url: Some(format!("https://{id}.example/mcp")),
                env_keys: vec![],
                plugin_id,
                enabled: true,
                updated_at: now,
            },
        )
        .unwrap();
    }

    let mut research = HotSession::new_main(HUB_AGENT_ID);
    research.id = "research-ext-window".into();
    research.kind = SessionKind::Fork;
    research.capability = Some("research".into());
    runtime.sessions.create(&research).await.unwrap();

    let scoped = bridge_call_in_session(
        &runtime,
        HUB_AGENT_ID,
        Some("research-ext-window"),
        "mcp_call",
        json!({"action": "list_servers"}),
    )
    .await;
    let ids = listed_server_ids(&scoped);
    assert!(ids.iter().any(|id| id == "global-tools"));
    assert!(ids.iter().any(|id| id == "plugin-research"));
    assert!(
        !ids.iter().any(|id| id == "plugin-coding"),
        "plugin-* server with plugin_id=None must still respect capability scope: {ids:?}"
    );

    // Non-hub ACP bootstrap prompt must include the compact MCP server directory.
    let plain = runtime.agents().get(PLAIN_AGENT_ID).unwrap();
    let plain_prompt = runtime
        .context()
        .build_acp_bootstrap_prompt(
            &plain,
            &HotSession::new_main(PLAIN_AGENT_ID),
            "claude-code",
            "help me",
            None,
        )
        .unwrap();
    assert!(
        plain_prompt.contains("## Connected MCP Servers")
            && plain_prompt.contains("global-tools")
            && plain_prompt.contains("mcp_call"),
        "non-hub ACP bootstrap prompt should list connected MCP servers: {plain_prompt}"
    );

    // Scoped ACP fork prompt must also list global + mounted capability MCPs without leaking others.
    let hub = runtime.agents().get(HUB_AGENT_ID).unwrap();
    let fork_prompt = runtime
        .context()
        .build_acp_fork_prompt_for_session(&hub, &research, "research topic", Some("research"))
        .unwrap();
    assert!(fork_prompt.contains("global-tools"));
    assert!(fork_prompt.contains("plugin-research"));
    assert!(!fork_prompt.contains("plugin-coding"));
}

#[tokio::test]
async fn non_hub_acp_receives_plugin_hooks_adapter_note_and_deferred_host_tools() {
    struct MockPluginPromptHook;

    #[async_trait]
    impl crate::runtime::RuntimeHook for MockPluginPromptHook {
        fn id(&self) -> &str {
            "test.mock_plugin_prompt"
        }

        fn extra_system_prompt(
            &self,
            agent: &crate::domain::AgentConfig,
            _kind: SessionKind,
        ) -> Option<String> {
            agent
                .has_plugin("moralink-ops")
                .then(|| "# 内置官方插件：MoraLink Ops (`moralink-ops`)\nUse `linkctl ssh`.".into())
        }
    }

    let tmp = tempdir().unwrap();
    let runtime = runtime_with_hub_and_plain_agent(tmp.path()).await;
    runtime.register_hook(Arc::new(MockPluginPromptHook));

    let mut plain = runtime.agents().get(PLAIN_AGENT_ID).unwrap();
    plain.plugins.push("moralink-ops".into());
    runtime.agents().save(&plain).unwrap();

    let session = HotSession::new_main(PLAIN_AGENT_ID);
    let bootstrap = runtime
        .context()
        .build_acp_bootstrap_prompt(&plain, &session, "codex", "检查运维节点", None)
        .unwrap();
    assert!(
        bootstrap.contains("- plugins: moralink-ops"),
        "ACP bootstrap must surface mounted plugins: {bootstrap}"
    );
    assert!(
        bootstrap.contains("## Astmora ACP Bridge") && bootstrap.contains("list_host"),
        "non-hub ACP bootstrap must include Astmora ACP Bridge guidance: {bootstrap}"
    );
    assert!(
        bootstrap.contains("内置官方插件：MoraLink Ops"),
        "ACP bootstrap must include RuntimeHook extra_system_prompts: {bootstrap}"
    );

    let fork_prompt = runtime
        .context()
        .build_acp_fork_prompt_for_session(&plain, &session, "巡检机器", None)
        .unwrap();
    assert!(
        fork_prompt.contains("内置官方插件：MoraLink Ops"),
        "ACP fork prompt must include RuntimeHook extra_system_prompts: {fork_prompt}"
    );
    assert!(fork_prompt.contains("## Astmora ACP Bridge"));

    // Even under Lean surface default, ACP `list_host` must expose deferred optional host tools
    // (`web_search`, `web_fetch`, `credential`, `session_open`) while still hiding hub-only tools.
    let listed = bridge_call(
        &runtime,
        PLAIN_AGENT_ID,
        "mcp_call",
        json!({"action": "list_host"}),
    )
    .await;
    assert_eq!(listed["result"]["isError"], false, "{listed}");
    let body: Value =
        serde_json::from_str(listed["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    let names: Vec<&str> = body["tools"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|t| t["name"].as_str())
        .collect();
    for expected in ["web_search", "web_fetch", "credential", "session_open", "collab_send"] {
        assert!(
            names.contains(&expected),
            "non-hub ACP list_host missing deferred tool `{expected}`: {names:?}"
        );
    }
    for forbidden in ["agent_foundry", "hub_orchestrate", "capability_forge"] {
        assert!(
            !names.contains(&forbidden),
            "non-hub ACP list_host leaked hub tool `{forbidden}`: {names:?}"
        );
    }
}

#[test]
fn resolve_turn_engine_honors_per_session_chat_engine_switches() {
    use crate::domain::SessionEngine;
    use crate::runtime::engine::resolve_turn_engine;

    let mut api_agent = crate::domain::AgentConfig::default_hub();
    api_agent.id = PLAIN_AGENT_ID.into();
    api_agent.is_hub = false;
    api_agent.engine = SessionEngine::Api;

    let mut chat_acp = HotSession::new_main_with_engine(
        PLAIN_AGENT_ID,
        SessionEngine::Acp {
            agent_id: "claude".into(),
        },
    );
    chat_acp.id = "chat-12345678".into();

    let (eng, model) = resolve_turn_engine(&api_agent, &chat_acp, Some("glm-5.3"));
    assert_eq!(
        eng,
        SessionEngine::Acp {
            agent_id: "claude".into()
        },
        "chat-* session switched to ACP must execute on ACP, not fall back to agent.engine"
    );
    assert_eq!(model, Some("glm-5.3"));

    // Reverse direction: an ACP-default agent with a chat-* session explicitly switched to Api.
    let mut acp_agent = api_agent.clone();
    acp_agent.engine = SessionEngine::Acp {
        agent_id: "codex".into(),
    };
    let mut chat_api = HotSession::new_main_with_engine(PLAIN_AGENT_ID, SessionEngine::Api);
    chat_api.id = "chat-87654321".into();
    let (eng2, model2) = resolve_turn_engine(&acp_agent, &chat_api, Some("glm-5.3"));
    assert_eq!(eng2, SessionEngine::Api);
    assert_eq!(model2, Some("glm-5.3"));

    // Legacy `main` session with default Api still inherits `agent.engine`.
    let legacy_main = HotSession::new_main(PLAIN_AGENT_ID);
    let (eng3, _) = resolve_turn_engine(&acp_agent, &legacy_main, None);
    assert_eq!(
        eng3,
        SessionEngine::Acp {
            agent_id: "codex".into()
        }
    );
}
