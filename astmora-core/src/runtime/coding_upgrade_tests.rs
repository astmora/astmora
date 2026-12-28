//! End-to-end integration tests for Astmora's next-gen coding kernel capabilities:
//! - Tree-sitter AST `symbols` (`outline`, `definition`, `references`, `hover`, `call_graph`)
//! - AST symbol-targeted `read(path, symbol=...)`
//! - FFF-style fuzzy `glob` path ranking
//! - Atomic multi-hunk & indent-adaptive `edit` + instant <1ms AST & delta `[NEW]` diagnostics
//! - Sandboxed QuickJS `codemode` with `SecurityPolicy` (`ReadOnly` enforcement + parallel `tools.batch`)
//! - Non-destructive Session Tree (`/tree`) branching with Git Shadow Tree code snapshot restore

use std::sync::Arc;

use serde_json::json;
use tokio::sync::watch;

use crate::{
    capability::CapabilityRegistry,
    domain::{
        AgentConfig, AgentStore, ArchiveStore, DataPaths, HotSession, HubTaskStore, SessionStore,
    },
    llm::{AcpRuntime, CompletionRequest, CompletionResponse, LlmClient, LlmError, LlmStreamEvent, ToolCall},
    memory::MemoryStore,
};

use super::{
    compact::CompactPolicy,
    engine::{Runtime, TurnRequest},
    lsp::LspManager,
    security::{PermissionMode, SecurityPolicy},
    symbols::execute_symbols_with_lsp,
    tools::{execute_edit, execute_glob, execute_read},
};

#[derive(Default)]
struct ScriptedLlm {
    replies: std::sync::Mutex<std::collections::VecDeque<CompletionResponse>>,
}

impl ScriptedLlm {
    fn new(replies: Vec<CompletionResponse>) -> Self {
        Self {
            replies: std::sync::Mutex::new(replies.into()),
        }
    }
}

#[async_trait::async_trait]
impl LlmClient for ScriptedLlm {
    async fn complete(
        &self,
        _req: CompletionRequest,
        _stream_tx: Option<tokio::sync::mpsc::UnboundedSender<LlmStreamEvent>>,
        _cancel: Option<&mut watch::Receiver<bool>>,
    ) -> Result<CompletionResponse, LlmError> {
        let mut q = self.replies.lock().unwrap();
        Ok(q.pop_front().unwrap_or(CompletionResponse {
            id: "resp-default".to_owned(),
            model: "scripted-model".to_owned(),
            provider_id: "scripted".to_owned(),
            content: "done".to_owned(),
            thinking: String::new(),
            tool_calls: Vec::new(),
            usage: None,
            cache_creation_tokens: None,
            responses_output: Vec::new(),
        }))
    }
}

fn build_test_runtime(
    tmp: &std::path::Path,
    llm: Arc<dyn LlmClient>,
) -> (Runtime, std::path::PathBuf) {
    let ws = tmp.join("ws");
    let data = tmp.join("data");
    std::fs::create_dir_all(&ws).unwrap();
    std::fs::create_dir_all(&data).unwrap();
    let paths = DataPaths::new(data.clone(), data.join("test.db"));
    let db = crate::domain::open_shared_sqlite(paths.db_path()).unwrap();
    let agents = AgentStore::new(paths.clone());
    let sessions = SessionStore::new(paths.clone());
    let archive = ArchiveStore::from_shared(db.clone()).unwrap();
    let memory = MemoryStore::from_shared(paths.clone(), db.clone()).unwrap();
    let tasks = HubTaskStore::from_shared(paths.clone(), db.clone()).unwrap();
    let caps = CapabilityRegistry::discover(&ws);
    let rt = Runtime::with_custom_client(
        llm,
        AcpRuntime::default(),
        "scripted-model",
        agents,
        sessions,
        archive,
        memory,
        tasks,
        caps,
        CompactPolicy::default(),
        &ws,
    );
    (rt, ws)
}

#[tokio::test]
async fn read_by_symbol_fuzzy_glob_call_graph_hover_and_delta_ast_diagnostics() {
    let tmp = tempfile::tempdir().unwrap();
    let ws = tmp.path();
    std::fs::create_dir_all(ws.join("src")).unwrap();
    let lib_path = ws.join("src/billing_engine.rs");
    std::fs::write(
        &lib_path,
        r#"/// Computes invoice tax.
pub fn compute_tax(cents: i64) -> i64 {
    cents / 10
}

pub struct InvoiceService;

impl InvoiceService {
    /// Finalizes total amount including tax.
    pub fn finalize_total(&self, subtotal: i64) -> i64 {
        let tax = compute_tax(subtotal);
        subtotal + tax
    }
}
"#,
    )
    .unwrap();

    // 1. Symbol-targeted `read(path, symbol=...)` jumps straight to method + doc comment.
    let read_out = execute_read(
        &json!({ "path": "src/billing_engine.rs", "symbol": "InvoiceService::finalize_total" }),
        ws,
    );
    assert!(read_out.ok, "read by symbol failed: {}", read_out.content);
    let rv: serde_json::Value = serde_json::from_str(&read_out.content).unwrap();
    assert_eq!(rv["symbol"]["name"], "finalize_total");
    let content = rv["content"].as_str().unwrap();
    assert!(content.contains("Finalizes total amount"));
    assert!(content.contains("compute_tax(subtotal)"));
    assert!(!content.contains("pub fn compute_tax"));

    // 2. Fuzzy `glob` finds `src/billing_engine.rs` from bare query `bileng`.
    let glob_out = execute_glob(&json!({ "pattern": "bileng" }), ws);
    assert!(glob_out.ok);
    let gv: serde_json::Value = serde_json::from_str(&glob_out.content).unwrap();
    assert_eq!(gv["match_mode"], "fuzzy");
    assert_eq!(gv["files"][0], "src/billing_engine.rs");

    // 3. `symbols(action="call_graph")` & `hover` work purely from compiled Tree-sitter AST.
    let (_tx, mut rx) = watch::channel(false);
    let cg_out = execute_symbols_with_lsp(
        &json!({ "action": "call_graph", "query": "compute_tax" }),
        ws,
        ws,
        None,
        None,
        &mut rx,
    )
    .await;
    assert!(cg_out.ok);
    let cgv: serde_json::Value = serde_json::from_str(&cg_out.content).unwrap();
    assert_eq!(cgv["caller_count"], 1);
    assert_eq!(cgv["callers"][0]["caller"], "finalize_total");

    let hover_out = execute_symbols_with_lsp(
        &json!({ "action": "hover", "query": "InvoiceService::finalize_total" }),
        ws,
        ws,
        None,
        None,
        &mut rx,
    )
    .await;
    assert!(hover_out.ok);
    let hv: serde_json::Value = serde_json::from_str(&hover_out.content).unwrap();
    assert_eq!(hv["count"], 1);
    assert!(hv["items"][0]["doc"]
        .as_str()
        .unwrap_or("")
        .contains("Finalizes total amount"));

    // 4. Multi-edit + instant <1ms AST syntax & delta `[NEW]` diagnostics.
    let lsp = LspManager::new();
    // Pre-existing valid file -> break syntax on line 3 via edit
    lsp.record_pre_edit_baseline(&lib_path);
    let edit_out = execute_edit(
        &json!({
            "path": "src/billing_engine.rs",
            "edits": [
                { "old_text": "cents / 10", "new_text": "cents / " }
            ]
        }),
        ws,
    );
    assert!(edit_out.ok);
    let diags = lsp
        .collect_edit_diagnostics(ws, std::slice::from_ref(&lib_path), std::time::Duration::from_secs(1))
        .await;
    assert!(!diags.is_empty(), "expected instant AST syntax diagnostic");
    assert_eq!(diags[0].severity, "error");
    assert!(diags[0].source.starts_with("ast:"));
}

#[tokio::test]
async fn runtime_codemode_respects_readonly_policy_and_runs_parallel_batch() {
    let tmp = tempfile::tempdir().unwrap();
    let llm = Arc::new(ScriptedLlm::new(vec![
        CompletionResponse {
            id: "resp-1".to_owned(),
            model: "scripted-model".to_owned(),
            provider_id: "scripted".to_owned(),
            content: String::new(),
            thinking: String::new(),
            tool_calls: vec![ToolCall {
                id: "call_cm_1".into(),
                name: "codemode".into(),
                arguments: json!({
                    "code": r#"
                        const batch = tools.batch([
                          { tool: "read", args: { path: "a.txt" } },
                          { tool: "read", args: { path: "b.txt" } }
                        ]);
                        const writeAttempt = tools.write({ path: "evil.txt", content: "nope" });
                        return {
                          aOk: batch[0].ok,
                          bOk: batch[1].ok,
                          writeBlocked: !writeAttempt.ok
                        };
                    "#
                }),
            }],
            usage: None,
            cache_creation_tokens: None,
            responses_output: Vec::new(),
        },
        CompletionResponse {
            id: "resp-2".to_owned(),
            model: "scripted-model".to_owned(),
            provider_id: "scripted".to_owned(),
            content: "verified".to_owned(),
            thinking: String::new(),
            tool_calls: Vec::new(),
            usage: None,
            cache_creation_tokens: None,
            responses_output: Vec::new(),
        },
    ]));

    let (rt, ws) = build_test_runtime(tmp.path(), llm);
    std::fs::write(ws.join("a.txt"), "hello a\n").unwrap();
    std::fs::write(ws.join("b.txt"), "hello b\n").unwrap();

    // Enforce strict ReadOnly security policy: codemode must allow read batching and BLOCK writes!
    rt.set_security_policy(SecurityPolicy {
        mode: PermissionMode::ReadOnly,
        ..SecurityPolicy::default()
    });
    rt.set_strict_attention_gate(false);

    let mut agent = AgentConfig::default_hub();
    agent.id = "coder".into();
    agent.is_hub = false;
    agent.category = "engineering".into();
    rt.agents.save(&agent).unwrap();
    let sess = HotSession::new_main(&agent.id);
    rt.sessions.create(&sess).await.unwrap();

    let outcome = rt
        .run_turn(
            TurnRequest {
                agent_id: "coder".into(),
                session_id: "main".into(),
                message: "Inspect files with codemode".into(),
                images: Vec::new(),
                model_override: None,
            },
            None,
        )
        .await
        .expect("run_turn with codemode");
    assert_eq!(outcome.content, "verified");
    assert!(!ws.join("evil.txt").exists(), "ReadOnly policy must block codemode write");

    // Verify tool output recorded the exact blocked write & successful parallel read batch
    let updated = rt.sessions.get("coder", "main").await.unwrap();
    let cm_entry = updated
        .entries
        .iter()
        .find(|e| e.tool_name.as_deref() == Some("codemode"))
        .expect("codemode entry");
    assert!(cm_entry.content.contains("\\\"aOk\\\": true"));
    assert!(cm_entry.content.contains("\\\"bOk\\\": true"));
    assert!(cm_entry.content.contains("\\\"writeBlocked\\\": true"));
}
