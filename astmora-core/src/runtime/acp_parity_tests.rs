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
                .has_plugin("ops-toolkit")
                .then(|| "# 内置官方插件：Ops Toolkit (`ops-toolkit`)\nUse `opsctl ssh`.".into())
        }
    }

    let tmp = tempdir().unwrap();
    let runtime = runtime_with_hub_and_plain_agent(tmp.path()).await;
    runtime.register_hook(Arc::new(MockPluginPromptHook));

    let mut plain = runtime.agents().get(PLAIN_AGENT_ID).unwrap();
    plain.plugins.push("ops-toolkit".into());
    runtime.agents().save(&plain).unwrap();

    let session = HotSession::new_main(PLAIN_AGENT_ID);
    let bootstrap = runtime
        .context()
        .build_acp_bootstrap_prompt(&plain, &session, "codex", "检查运维节点", None)
        .unwrap();
    assert!(
        bootstrap.contains("- plugins: ops-toolkit"),
        "ACP bootstrap must surface mounted plugins: {bootstrap}"
    );
    assert!(
        bootstrap.contains("## Astmora ACP Bridge") && bootstrap.contains("list_host"),
        "non-hub ACP bootstrap must include Astmora ACP Bridge guidance: {bootstrap}"
    );
    assert!(
        bootstrap.contains("内置官方插件：Ops Toolkit"),
        "ACP bootstrap must include RuntimeHook extra_system_prompts: {bootstrap}"
    );

    let fork_prompt = runtime
        .context()
        .build_acp_fork_prompt_for_session(&plain, &session, "巡检机器", None)
        .unwrap();
    assert!(
        fork_prompt.contains("内置官方插件：Ops Toolkit"),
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

struct MockRemoteAcp {
    requests: Arc<std::sync::Mutex<Vec<crate::llm::AcpTurnRequest>>>,
    fail_next: Arc<std::sync::atomic::AtomicBool>,
    counter: std::sync::atomic::AtomicUsize,
}

impl MockRemoteAcp {
    fn new() -> Self {
        Self {
            requests: Arc::new(std::sync::Mutex::new(Vec::new())),
            fail_next: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            counter: std::sync::atomic::AtomicUsize::new(0),
        }
    }
}

#[async_trait]
impl crate::runtime::extensions::RemoteAcpExecutor for MockRemoteAcp {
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
        _events: Option<tokio::sync::mpsc::UnboundedSender<crate::llm::AcpEvent>>,
        _cancel: Option<&mut tokio::sync::watch::Receiver<bool>>,
    ) -> Result<crate::llm::AcpTurnOutcome, crate::llm::AcpError> {
        self.requests.lock().unwrap().push(request);
        if self
            .fail_next
            .swap(false, std::sync::atomic::Ordering::SeqCst)
        {
            return Err(crate::llm::AcpError::Protocol("simulated ACP outage".into()));
        }
        let n = self
            .counter
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst)
            + 1;
        Ok(crate::llm::AcpTurnOutcome {
            session_id: "acp-sync-sid-1".into(),
            content: format!("ACP_REPLY_{n}"),
            thinking: String::new(),
            stop_reason: "end_turn".into(),
            reused_session: n > 1,
            usage: Some(crate::llm::AcpUsage {
                used_tokens: Some(1200),
                context_size: Some(200_000),
            }),
            current_mode: None,
            current_model: Some("claude-sonnet-4".into()),
        })
    }

    async fn close_window(&self, _device_id: &str, _agent_id: &str, _window_id: &str) {}
}

#[tokio::test]
async fn proactive_out_of_band_messages_sync_into_resumed_acp_turns_and_survive_failure() {
    let tmp = tempdir().unwrap();
    let runtime = runtime_with_hub_and_plain_agent(tmp.path()).await;
    let mock_acp = Arc::new(MockRemoteAcp::new());
    runtime.set_remote_acp_executor(Some(mock_acp.clone()));

    let mut hub = runtime.agents().get(HUB_AGENT_ID).unwrap();
    hub.engine = crate::domain::SessionEngine::Acp {
        agent_id: "claude".into(),
    };
    hub.device_id = Some("dev-mock".into());
    runtime.agents().save(&hub).unwrap();

    // Turn 1 establishes the live ACP session ID.
    runtime
        .run_turn(
            crate::runtime::TurnRequest {
                agent_id: HUB_AGENT_ID.into(),
                session_id: MAIN_SESSION_ID.into(),
                message: "你好".into(),
                images: vec![],
                model_override: None,
            },
            None,
        )
        .await
        .unwrap();

    // Deliver a proactive companion message directly into main (bypassing ACP).
    let proactive_seq = runtime
        .deliver_proactive_assistant_message(
            HUB_AGENT_ID,
            MAIN_SESSION_ID,
            "早安：1. Nabe 缺陷卡收口 / 2. 补体验官",
        )
        .await
        .unwrap();
    let hot_after_proactive = runtime
        .sessions()
        .get(HUB_AGENT_ID, MAIN_SESSION_ID)
        .await
        .unwrap();
    assert_eq!(hot_after_proactive.acp_pending_sync_seqs, vec![proactive_seq]);

    // Turn 2 resumes the ACP session and must receive the out-of-band proactive message before user input.
    runtime
        .run_turn(
            crate::runtime::TurnRequest {
                agent_id: HUB_AGENT_ID.into(),
                session_id: MAIN_SESSION_ID.into(),
                message: "你 处理吧".into(),
                images: vec![],
                model_override: None,
            },
            None,
        )
        .await
        .unwrap();
    {
        let reqs = mock_acp.requests.lock().unwrap();
        assert_eq!(reqs.len(), 2);
        assert_eq!(reqs[1].existing_session_id.as_deref(), Some("acp-sync-sid-1"));
        let p2 = &reqs[1].prompt;
        let oob_idx = p2
            .find("## Out-of-Band Session Messages Since Your Last Turn")
            .expect("missing out-of-band section");
        let msg_idx = p2.find("Nabe 缺陷卡收口").expect("missing proactive text");
        let user_idx = p2.find("## User Message\n你 处理吧").expect("missing user message");
        assert!(oob_idx < msg_idx && msg_idx < user_idx, "unexpected prompt order: {p2}");
    }
    let hot_after_t2 = runtime
        .sessions()
        .get(HUB_AGENT_ID, MAIN_SESSION_ID)
        .await
        .unwrap();
    assert!(
        hot_after_t2.acp_pending_sync_seqs.is_empty(),
        "pending seqs must clear after resumed turn succeeds: {:?}",
        hot_after_t2.acp_pending_sync_seqs
    );

    // Turn 3 must NOT re-send already-synced out-of-band messages.
    runtime
        .run_turn(
            crate::runtime::TurnRequest {
                agent_id: HUB_AGENT_ID.into(),
                session_id: MAIN_SESSION_ID.into(),
                message: "继续".into(),
                images: vec![],
                model_override: None,
            },
            None,
        )
        .await
        .unwrap();
    {
        let reqs = mock_acp.requests.lock().unwrap();
        assert_eq!(reqs.len(), 3);
        assert!(!reqs[2].prompt.contains("Nabe 缺陷卡收口"));
        assert!(!reqs[2].prompt.contains("Out-of-Band Session Messages"));
    }

    // Failed ACP turn must preserve pending seqs so the retry delivers them.
    let retry_seq = runtime
        .deliver_proactive_assistant_message(
            HUB_AGENT_ID,
            MAIN_SESSION_ID,
            "第二条提醒：需要复核失败重试",
        )
        .await
        .unwrap();
    mock_acp
        .fail_next
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let err = runtime
        .run_turn(
            crate::runtime::TurnRequest {
                agent_id: HUB_AGENT_ID.into(),
                session_id: MAIN_SESSION_ID.into(),
                message: "收到".into(),
                images: vec![],
                model_override: None,
            },
            None,
        )
        .await;
    assert!(err.is_err());
    let hot_after_fail = runtime
        .sessions()
        .get(HUB_AGENT_ID, MAIN_SESSION_ID)
        .await
        .unwrap();
    assert_eq!(hot_after_fail.acp_pending_sync_seqs, vec![retry_seq]);

    runtime
        .run_turn(
            crate::runtime::TurnRequest {
                agent_id: HUB_AGENT_ID.into(),
                session_id: MAIN_SESSION_ID.into(),
                message: "重试一下".into(),
                images: vec![],
                model_override: None,
            },
            None,
        )
        .await
        .unwrap();
    {
        let reqs = mock_acp.requests.lock().unwrap();
        assert_eq!(reqs.len(), 5);
        assert!(reqs[4].prompt.contains("第二条提醒：需要复核失败重试"));
    }
    let hot_after_retry = runtime
        .sessions()
        .get(HUB_AGENT_ID, MAIN_SESSION_ID)
        .await
        .unwrap();
    assert!(hot_after_retry.acp_pending_sync_seqs.is_empty());

    // Concurrent-arrival safety: clearing delivered seq_a preserves newer seq_b.
    let now = chrono::Utc::now();
    let mk_oob = |seq: i64, text: &str| crate::domain::SessionEntry {
        seq,
        role: crate::llm::MessageRole::Assistant,
        content: text.into(),
        thinking: None,
        images: vec![],
        tool_calls: vec![],
        tool_call_id: None,
        tool_name: None,
        tool_path: None,
        tool_paths: vec![],
        responses_output: vec![],
        created_at: now,
    };
    runtime
        .sessions()
        .append_out_of_band_entries(
            HUB_AGENT_ID,
            MAIN_SESSION_ID,
            vec![mk_oob(9001, "oob A"), mk_oob(9002, "oob B")],
        )
        .await
        .unwrap();
    let after_partial = runtime
        .sessions()
        .clear_acp_pending_sync_seqs(HUB_AGENT_ID, MAIN_SESSION_ID, &[9001])
        .await
        .unwrap();
    assert_eq!(after_partial.acp_pending_sync_seqs, vec![9002]);
}

#[tokio::test]
async fn hub_main_acp_enforces_workspace_read_only_while_specialist_and_hub_fork_stay_writable() {
    let tmp = tempdir().unwrap();
    let runtime = runtime_with_hub_and_plain_agent(tmp.path()).await;
    runtime.configure_mcp_bridge("http://127.0.0.1:18100", "bridge-secret");
    let mock_acp = Arc::new(MockRemoteAcp::new());
    runtime.set_remote_acp_executor(Some(mock_acp.clone()));

    for id in [HUB_AGENT_ID, PLAIN_AGENT_ID] {
        let mut cfg = runtime.agents().get(id).unwrap();
        cfg.engine = crate::domain::SessionEngine::Acp {
            agent_id: "claude".into(),
        };
        cfg.device_id = Some("dev-mock".into());
        runtime.agents().save(&cfg).unwrap();
    }

    // 1. Hub main: workspace_read_only = true, read_only = false (MCP stays writable), <hub-main-guard> present.
    runtime
        .run_turn(
            crate::runtime::TurnRequest {
                agent_id: HUB_AGENT_ID.into(),
                session_id: MAIN_SESSION_ID.into(),
                message: "检查进度".into(),
                images: vec![],
                model_override: None,
            },
            None,
        )
        .await
        .unwrap();

    // 2. Non-hub specialist main: workspace_read_only = false, no <hub-main-guard>.
    runtime
        .run_turn(
            crate::runtime::TurnRequest {
                agent_id: PLAIN_AGENT_ID.into(),
                session_id: MAIN_SESSION_ID.into(),
                message: "修个 bug".into(),
                images: vec![],
                model_override: None,
            },
            None,
        )
        .await
        .unwrap();

    // 3. Hub isolated Fork via `session_open` (run_acp_fork) AND follow-up turn (run_acp_session_turn):
    // both must keep workspace_read_only = false!
    let McpBridgeResponse::Ok(opened) = runtime
        .handle_mcp_bridge_request_with_context(
            HUB_AGENT_ID,
            Some("bridge-secret"),
            &json!({
                "jsonrpc": "2.0",
                "id": 7,
                "method": "tools/call",
                "params": {
                    "name": "session_open",
                    "arguments": {"goal": "run isolated check", "engine": "acp:claude", "keep_open": true}
                }
            }),
            &McpBridgeContext::default(),
        )
        .await
    else {
        panic!("expected Ok from session_open");
    };
    assert_eq!(opened["result"]["isError"], false, "{opened}");
    let fork_id = runtime
        .list_forks(Some(HUB_AGENT_ID))
        .into_iter()
        .find(|f| f.keep_open)
        .expect("kept-open fork")
        .session_id;
    runtime
        .run_turn(
            crate::runtime::TurnRequest {
                agent_id: HUB_AGENT_ID.into(),
                session_id: fork_id,
                message: "follow-up in fork".into(),
                images: vec![],
                model_override: None,
            },
            None,
        )
        .await
        .unwrap();

    let reqs = mock_acp.requests.lock().unwrap();
    assert_eq!(reqs.len(), 4);

    let hub_main = &reqs[0];
    assert!(hub_main.workspace_read_only);
    assert!(!hub_main.read_only);
    assert!(hub_main.prompt.contains("<hub-main-guard>"));
    let Some((bridge_url, _)) = hub_main
        .mcp_servers
        .iter()
        .find_map(crate::llm::AcpMcpServer::http_endpoint)
    else {
        panic!("expected astmora-core MCP server on hub_main");
    };
    assert!(
        !bridge_url.contains("ro=1"),
        "hub main bridge URL must stay writable for orchestration: {bridge_url}"
    );

    let specialist_main = &reqs[1];
    assert!(!specialist_main.workspace_read_only);
    assert!(!specialist_main.prompt.contains("<hub-main-guard>"));

    let hub_fork_open = &reqs[2];
    assert!(!hub_fork_open.workspace_read_only);

    let hub_fork_followup = &reqs[3];
    assert!(!hub_fork_followup.workspace_read_only);
    assert!(!hub_fork_followup.prompt.contains("<hub-main-guard>"));
}

#[tokio::test]
async fn bridge_denies_mutating_hands_tools_on_hub_main_while_keeping_orchestration_and_memory_writable() {
    let tmp = tempdir().unwrap();
    let runtime = runtime_with_hub_and_plain_agent(tmp.path()).await;
    std::fs::write(tmp.path().join("sample.txt"), "hello world\n").unwrap();

    let split_ctx = McpBridgeContext::from_query_str(Some("session=main&hands=local"));
    assert!(!split_ctx.read_only);

    // Mutating hands tools are denied on Hub main even when split-hands `ro` is false.
    for (tool, args) in [
        ("write", json!({"path": "blocked.txt", "content": "x"})),
        (
            "edit",
            json!({"path": "sample.txt", "old_string": "hello", "new_string": "hi"}),
        ),
        ("bash", json!({"command": "echo nope"})),
        (
            "mcp_call",
            json!({"action": "bash", "arguments": {"command": "echo nope"}}),
        ),
    ] {
        let resp = runtime
            .handle_mcp_bridge_request_with_context(
                HUB_AGENT_ID,
                None,
                &json!({
                    "jsonrpc": "2.0",
                    "id": 10,
                    "method": "tools/call",
                    "params": { "name": tool, "arguments": args }
                }),
                &split_ctx,
            )
            .await;
        let McpBridgeResponse::Ok(body) = resp else {
            panic!("expected Ok envelope for {tool}");
        };
        assert_eq!(body["result"]["isError"], true, "{tool} must be denied: {body}");
        let text = body["result"]["content"][0]["text"].as_str().unwrap_or("");
        assert!(
            text.contains("denied in intelligence-hub main session"),
            "unexpected error for {tool}: {text}"
        );
    }

    // Read-only hands inspection, memory_write, and Hub orchestration remain allowed on Hub main.
    for (tool, args) in [
        (
            "mcp_call",
            json!({"action": "read", "arguments": {"path": "sample.txt", "raw": true}}),
        ),
        (
            "memory_write",
            json!({"kind": "fact", "content": "hub main preference note"}),
        ),
        ("agent_foundry", json!({"action": "list"})),
    ] {
        let resp = runtime
            .handle_mcp_bridge_request_with_context(
                HUB_AGENT_ID,
                None,
                &json!({
                    "jsonrpc": "2.0",
                    "id": 11,
                    "method": "tools/call",
                    "params": { "name": tool, "arguments": args }
                }),
                &split_ctx,
            )
            .await;
        let McpBridgeResponse::Ok(body) = resp else {
            panic!("expected Ok envelope for {tool}");
        };
        assert_eq!(body["result"]["isError"], false, "{tool} must succeed: {body}");
    }

    // Non-hub specialist main session is NOT restricted by the hub main guard.
    let specialist_write = runtime
        .handle_mcp_bridge_request_with_context(
            PLAIN_AGENT_ID,
            None,
            &json!({
                "jsonrpc": "2.0",
                "id": 12,
                "method": "tools/call",
                "params": {
                    "name": "write",
                    "arguments": { "path": "specialist.txt", "content": "ok" }
                }
            }),
            &split_ctx,
        )
        .await;
    let McpBridgeResponse::Ok(spec_body) = specialist_write else {
        panic!("expected Ok envelope for specialist write");
    };
    assert_eq!(
        spec_body["result"]["isError"], false,
        "specialist main write must succeed: {spec_body}"
    );
    assert_eq!(
        std::fs::read_to_string(tmp.path().join("specialist.txt")).unwrap(),
        "ok"
    );
}

#[tokio::test]
async fn hub_ops_brain_and_fork_roles_acp_enforce_workspace_read_only_appropriately() {
    use crate::domain::{HotSession, HubForkRole, SessionEngine, SessionKind, BRAIN_OPS_SESSION_ID};

    let tmp = tempdir().unwrap();
    let runtime = runtime_with_hub_and_plain_agent(tmp.path()).await;
    runtime.configure_mcp_bridge("http://127.0.0.1:18100", "bridge-secret");
    let mock_acp = Arc::new(MockRemoteAcp::new());
    runtime.set_remote_acp_executor(Some(mock_acp.clone()));

    let mut cfg = runtime.agents().get(HUB_AGENT_ID).unwrap();
    cfg.engine = SessionEngine::Acp {
        agent_id: "claude".into(),
    };
    cfg.device_id = Some("dev-mock".into());
    runtime.agents().save(&cfg).unwrap();

    // 1. Permanent `brain-ops` session
    runtime
        .sessions()
        .load_or_create_hub_mind(HUB_AGENT_ID, BRAIN_OPS_SESSION_ID)
        .await
        .unwrap();
    runtime
        .set_session_acp_config(
            HUB_AGENT_ID,
            BRAIN_OPS_SESSION_ID,
            SessionEngine::Acp {
                agent_id: "claude".into(),
            },
            None,
            None,
            None,
        )
        .await
        .unwrap();

    // 2. Role-scoped Hub Fork sessions (`role:research`, `role:forge`, `role:action`)
    let mut fork_sids = Vec::new();
    for role in [
        HubForkRole::Research,
        HubForkRole::Forge,
        HubForkRole::Action,
    ] {
        let sid = format!("fork-acp-{}", role.as_str());
        let mut fork = HotSession::new_main(HUB_AGENT_ID);
        fork.id = sid.clone();
        fork.kind = SessionKind::Fork;
        fork.parent_session_id = Some("main".into());
        fork.capability = Some(role.capability_tag());
        fork.engine = SessionEngine::Acp {
            agent_id: "claude".into(),
        };
        fork.target_device = None;
        fork.acp_device = None;
        runtime.sessions().create(&fork).await.unwrap();
        fork_sids.push(sid);
    }

    let mut run_sids = vec![BRAIN_OPS_SESSION_ID.to_owned()];
    run_sids.extend(fork_sids.clone());
    for sid in &run_sids {
        runtime
            .run_turn(
                crate::runtime::TurnRequest {
                    agent_id: HUB_AGENT_ID.into(),
                    session_id: sid.clone(),
                    message: format!("run {sid}"),
                    images: vec![],
                    model_override: None,
                },
                None,
            )
            .await
            .unwrap();
    }

    let reqs = mock_acp.requests.lock().unwrap();
    assert_eq!(reqs.len(), 4);
    assert!(reqs[0].workspace_read_only, "brain-ops must be read-only");
    assert!(reqs[1].workspace_read_only, "role:research fork must be read-only");
    assert!(reqs[2].workspace_read_only, "role:forge fork must be read-only");
    assert!(!reqs[3].workspace_read_only, "role:action fork must allow writes");
    drop(reqs);

    // Hands bridge guard mirrors read-only brain/forks vs writable role:action fork.
    for ro_sid in [BRAIN_OPS_SESSION_ID, fork_sids[0].as_str(), fork_sids[1].as_str()] {
        let ro_ctx = McpBridgeContext::from_query_str(Some(&format!("session={ro_sid}&hands=local")));
        let McpBridgeResponse::Ok(resp) = runtime
            .handle_mcp_bridge_request_with_context(
                HUB_AGENT_ID,
                Some("bridge-secret"),
                &json!({
                    "jsonrpc": "2.0",
                    "id": 20,
                    "method": "tools/call",
                    "params": {"name": "write", "arguments": {"path": "blocked.txt", "content": "no"}}
                }),
                &ro_ctx,
            )
            .await
        else {
            panic!("expected Ok envelope for {ro_sid}");
        };
        assert_eq!(resp["result"]["isError"], true, "{ro_sid} write must be denied");
    }

    let action_sid = &fork_sids[2];
    let action_ctx = McpBridgeContext::from_query_str(Some(&format!(
        "session={action_sid}&hands=local"
    )));
    let McpBridgeResponse::Ok(action_resp) = runtime
        .handle_mcp_bridge_request_with_context(
            HUB_AGENT_ID,
            Some("bridge-secret"),
            &json!({
                "jsonrpc": "2.0",
                "id": 21,
                "method": "tools/call",
                "params": {"name": "write", "arguments": {"path": "action.txt", "content": "yes"}}
            }),
            &action_ctx,
        )
        .await
    else {
        panic!("expected Ok envelope for role:action fork");
    };
    assert_eq!(action_resp["result"]["isError"], false, "{action_resp}");
    assert_eq!(
        std::fs::read_to_string(tmp.path().join("action.txt")).unwrap(),
        "yes"
    );

    // Native bridge tools (`memory_write`, `schedule`, `memory_recall`) must also honor per-session
    // Hub plane boundaries on both `tools/list` and `tools/call` (never bypassing `HubToolScope` /
    // main-session exclusives when `read_only == false`, e.g. on `role:action` or `role:general`).
    let mut general_fork = HotSession::new_main(HUB_AGENT_ID);
    general_fork.id = "fork-general-bridge".into();
    general_fork.kind = SessionKind::Fork;
    general_fork.parent_session_id = Some("main".into());
    general_fork.capability = Some(HubForkRole::General.capability_tag());
    runtime.sessions().create(&general_fork).await.unwrap();

    for denied_sid in [action_sid.as_str(), "fork-general-bridge"] {
        let ctx = McpBridgeContext::from_query_str(Some(&format!("session={denied_sid}")));
        let McpBridgeResponse::Ok(mem_write_resp) = runtime
            .handle_mcp_bridge_request_with_context(
                HUB_AGENT_ID,
                Some("bridge-secret"),
                &json!({
                    "jsonrpc": "2.0",
                    "id": 30,
                    "method": "tools/call",
                    "params": {"name": "memory_write", "arguments": {"kind": "fact", "content": "unauthorized fork write"}}
                }),
                &ctx,
            )
            .await
        else {
            panic!("expected Ok envelope for {denied_sid}");
        };
        assert_eq!(
            mem_write_resp["result"]["isError"],
            true,
            "`memory_write` must be denied over MCP bridge in `{denied_sid}`: {mem_write_resp}"
        );
    }

    // Back-brain (`brain-ops`) intentionally allows `memory_write` (for dynamic evolution &
    // experience distillation), while still denying main-only tools like `schedule`.
    let ops_ctx = McpBridgeContext::from_query_str(Some(&format!("session={BRAIN_OPS_SESSION_ID}")));
    let McpBridgeResponse::Ok(ops_mem_resp) = runtime
        .handle_mcp_bridge_request_with_context(
            HUB_AGENT_ID,
            Some("bridge-secret"),
            &json!({
                "jsonrpc": "2.0",
                "id": 301,
                "method": "tools/call",
                "params": {"name": "memory_write", "arguments": {"kind": "rule", "content": "backbrain evolution memory write"}}
            }),
            &ops_ctx,
        )
        .await
    else {
        panic!("expected Ok envelope for brain-ops memory_write");
    };
    assert_eq!(
        ops_mem_resp["result"]["isError"], false,
        "`memory_write` must be allowed in `brain-ops`: {ops_mem_resp}"
    );
    let McpBridgeResponse::Ok(ops_sched_resp) = runtime
        .handle_mcp_bridge_request_with_context(
            HUB_AGENT_ID,
            Some("bridge-secret"),
            &json!({
                "jsonrpc": "2.0",
                "id": 302,
                "method": "tools/call",
                "params": {"name": "schedule", "arguments": {"action": "list"}}
            }),
            &ops_ctx,
        )
        .await
    else {
        panic!("expected Ok envelope for brain-ops schedule");
    };
    assert_eq!(
        ops_sched_resp["result"]["isError"], false,
        "Single-Brain v5: `schedule` must be allowed over MCP bridge in `brain-ops`: {ops_sched_resp}"
    );
    let McpBridgeResponse::Ok(ops_bash_resp) = runtime
        .handle_mcp_bridge_request_with_context(
            HUB_AGENT_ID,
            Some("bridge-secret"),
            &json!({
                "jsonrpc": "2.0",
                "id": 303,
                "method": "tools/call",
                "params": {"name": "bash", "arguments": {"command": "echo hi"}}
            }),
            &ops_ctx,
        )
        .await
    else {
        panic!("expected Ok envelope for brain-ops bash denial");
    };
    assert_eq!(
        ops_bash_resp["result"]["isError"], true,
        "Single-Brain v5: blocking `bash` must be denied in `brain-ops`: {ops_bash_resp}"
    );

    // Zero-tool hub background sessions declared via `RuntimeHook::session_plane_override`
    // expose zero tools over MCP bridge too.
    struct ZeroToolBgHook;
    #[async_trait::async_trait]
    impl crate::runtime::extensions::RuntimeHook for ZeroToolBgHook {
        fn id(&self) -> &str {
            "zero-tool-bg-test"
        }
        fn session_plane_override(
            &self,
            agent: &crate::domain::AgentConfig,
            session: &HotSession,
        ) -> Option<crate::runtime::extensions::SessionPlaneOverride> {
            if agent.is_hub
                && session.kind == SessionKind::Background
                && (session.id.starts_with("bg-companion-")
                    || session.capability.as_deref() == Some("companion_compose"))
            {
                Some(crate::runtime::extensions::SessionPlaneOverride::ZeroTools)
            } else {
                None
            }
        }
    }
    runtime.register_hook(Arc::new(ZeroToolBgHook));

    let mut companion_bg = HotSession::new_main(HUB_AGENT_ID);
    companion_bg.id = "bg-companion-bridge".into();
    companion_bg.kind = SessionKind::Background;
    companion_bg.capability = Some("companion_compose".into());
    companion_bg.background = true;
    runtime.sessions().create(&companion_bg).await.unwrap();
    let companion_ctx =
        McpBridgeContext::from_query_str(Some("session=bg-companion-bridge"));
    let McpBridgeResponse::Ok(companion_list) = runtime
        .handle_mcp_bridge_request_with_context(
            HUB_AGENT_ID,
            Some("bridge-secret"),
            &json!({"jsonrpc": "2.0", "id": 31, "method": "tools/list"}),
            &companion_ctx,
        )
        .await
    else {
        panic!("expected Ok envelope for zero-tool tools/list");
    };
    assert!(
        companion_list["result"]["tools"]
            .as_array()
            .unwrap()
            .is_empty(),
        "zero-tool background window must advertise zero bridge tools: {companion_list}"
    );
}

#[tokio::test]
async fn brain_ops_falls_back_to_agent_acp_when_no_api_model_configured_and_stays_api_when_available() {
    use crate::domain::{SessionEngine, BRAIN_OPS_SESSION_ID};
    use crate::llm::{CompletionRequest, CompletionResponse, EventSink, LlmClient, LlmError};

    struct UnconfiguredApiLlm;
    #[async_trait::async_trait]
    impl LlmClient for UnconfiguredApiLlm {
        async fn complete(
            &self,
            _req: CompletionRequest,
            _events: Option<EventSink>,
            _cancel: Option<&mut tokio::sync::watch::Receiver<bool>>,
        ) -> Result<CompletionResponse, LlmError> {
            Err(LlmError::ModelNotFound("<default>".into()))
        }

        fn configured_default_model(&self) -> Option<String> {
            Some(String::new())
        }

        async fn can_resolve_model(&self, _model: &str) -> bool {
            false
        }
    }

    // 1. ACP-only hub (no API model configured): `brain-ops` inherits `agent.engine` (ACP) instead
    // of crashing with `model not found: <default>`.
    let tmp = tempdir().unwrap();
    let paths = DataPaths::from_data_dir(tmp.path().join(".data"));
    let agents = AgentStore::new(paths.clone());
    agents.ensure_hub_bootstrapped().unwrap();
    let sessions = SessionStore::new(paths.clone());
    let archive = ArchiveStore::open(paths.db_path()).unwrap();
    let memory = MemoryStore::open(paths.clone()).unwrap();
    let tasks = HubTaskStore::open(paths.clone()).unwrap();
    let runtime = Runtime::with_custom_client(
        Arc::new(UnconfiguredApiLlm),
        AcpRuntime::default(),
        "",
        agents,
        sessions,
        archive,
        memory,
        tasks,
        CapabilityRegistry::discover(tmp.path()),
        CompactPolicy::default(),
        tmp.path(),
    );
    let mock_acp = Arc::new(MockRemoteAcp::new());
    runtime.set_remote_acp_executor(Some(mock_acp.clone()));

    let mut cfg = runtime.agents().get(HUB_AGENT_ID).unwrap();
    cfg.engine = SessionEngine::Acp {
        agent_id: "claude".into(),
    };
    cfg.model = None;
    cfg.device_id = Some("dev-mock".into());
    runtime.agents().save(&cfg).unwrap();

    // `brain-ops` starts with default `engine: SessionEngine::Api`
    let ops = runtime
        .sessions()
        .load_or_create_hub_mind(HUB_AGENT_ID, BRAIN_OPS_SESSION_ID)
        .await
        .unwrap();
    assert_eq!(ops.engine, SessionEngine::Api);

    // Explicit `api:` override must NOT silently switch to ACP.
    let (explicit_eng, explicit_model) = runtime
        .resolve_effective_turn_engine(&cfg, &ops, Some("api:custom-api"))
        .await;
    assert_eq!(explicit_eng, SessionEngine::Api);
    assert_eq!(explicit_model, Some("custom-api"));

    // Default background turn falls back to ACP and succeeds!
    let outcome = runtime
        .run_turn(
            crate::runtime::TurnRequest {
                agent_id: HUB_AGENT_ID.into(),
                session_id: BRAIN_OPS_SESSION_ID.into(),
                message: "添加项目负责人".into(),
                images: vec![],
                model_override: None,
            },
            None,
        )
        .await
        .expect("ACP-only brain-ops must succeed by inheriting agent ACP engine");
    assert!(!outcome.content.is_empty());
    assert_eq!(
        mock_acp.requests.lock().unwrap().len(),
        1,
        "expected brain-ops turn to route via ACP"
    );

    // 2. Hybrid hub (ACP main + available API model): `brain-ops` keeps `SessionEngine::Api`.
    let tmp2 = tempdir().unwrap();
    let hybrid_runtime = runtime_with_hub_and_plain_agent(tmp2.path()).await;
    let mock_acp2 = Arc::new(MockRemoteAcp::new());
    hybrid_runtime.set_remote_acp_executor(Some(mock_acp2));
    let mut cfg2 = hybrid_runtime.agents().get(HUB_AGENT_ID).unwrap();
    cfg2.engine = SessionEngine::Acp {
        agent_id: "claude".into(),
    };
    cfg2.device_id = Some("dev-mock".into());
    hybrid_runtime.agents().save(&cfg2).unwrap();
    let ops2 = hybrid_runtime
        .sessions()
        .load_or_create_hub_mind(HUB_AGENT_ID, BRAIN_OPS_SESSION_ID)
        .await
        .unwrap();
    let (resolved_eng, _) = hybrid_runtime
        .resolve_effective_turn_engine(&cfg2, &ops2, None)
        .await;
    assert_eq!(
        resolved_eng,
        SessionEngine::Api,
        "hybrid setup with resolvable API model must keep brain-ops on Api"
    );
}
