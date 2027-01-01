//! Wave-based multi-window DAG scheduler and `plan_mode` lifecycle controller.
//!
//! Bridges `BoardStore` DAG execution graphs with `session_open` isolated Git worktrees:
//! - Enforces disjoint `write_scope` conflict detection across concurrent write windows.
//! - Caps live concurrent windows per DAG (`max_parallel_windows`, default `5`).
//! - Automatically squash-merges completed `worktree_write` forks into the main checkout so
//!   downstream waves and QA windows immediately observe upstream changes.
//! - Event-chains newly unlocked `Ready` nodes into the next parallel wave without waiting for
//!   manual LLM round-trips when `auto_execute` is enabled.

use std::path::Path;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::sync::{mpsc, watch};

use crate::domain::{
    AgentConfig, BoardDag, CreateDagNodeSpec, CreateDagRequest, DagNode, DagNodeExecMode,
    DagNodePlanMeta, DagNodeStatus, DagStatus, HotSession, SessionKind, SessionPlanPhase,
    SessionPlanState,
};

use super::{
    engine::{CollabTrace, Runtime},
    events::RuntimeEvent,
    tools::ToolExecutionOutput,
};

/// Extended node specification accepted by `plan_mode(action="submit")` and `dag_board(action="create")`.
#[derive(Clone, Debug, Default, Deserialize)]
pub struct PlanDagNodeInput {
    #[serde(default)]
    pub id: Option<String>,
    pub title: String,
    #[serde(default)]
    pub detail: Option<String>,
    #[serde(default)]
    pub depends_on: Vec<String>,
    #[serde(default)]
    pub exec_mode: Option<String>,
    #[serde(default)]
    pub write_scope: Vec<String>,
    #[serde(default)]
    pub capability: Option<String>,
    #[serde(default)]
    pub target_model: Option<String>,
    #[serde(default)]
    pub verify_cmd: Option<String>,
    #[serde(default)]
    pub max_retries: Option<u32>,
}

/// Pure scheduling decision returned by [`select_dispatchable_wave_nodes`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WaveSelection {
    pub selected: Vec<DagNode>,
    pub skipped_conflict: Vec<String>,
    pub skipped_capacity: Vec<String>,
    pub running_count: usize,
}

/// Structured summary returned when a wave dispatch pass completes.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct WaveDispatchReport {
    pub dag_id: String,
    pub max_parallel_windows: usize,
    pub running_before: usize,
    pub dispatched_nodes: Vec<WaveDispatchedNode>,
    pub skipped_conflict: Vec<String>,
    pub skipped_capacity: Vec<String>,
    pub errors: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct WaveDispatchedNode {
    pub node_id: String,
    pub title: String,
    pub exec_mode: DagNodeExecMode,
    pub worktree: bool,
    pub read_only: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
}

/// Check whether `dir` (or any ancestor) is a Git checkout supporting `git worktree add`.
fn is_git_repo_dir(dir: &Path) -> bool {
    let mut cur = Some(dir);
    while let Some(p) = cur {
        if p.join(".git").exists() {
            return true;
        }
        cur = p.parent();
    }
    false
}

/// Normalize a relative `write_scope` path for prefix overlap checks.
pub fn normalize_scope_path(raw: &str) -> String {
    let mut s = raw.trim().replace('\\', "/");
    while let Some(rest) = s.strip_prefix("./") {
        s = rest.to_owned();
    }
    while s.starts_with('/') {
        s.remove(0);
    }
    while s.ends_with('/') {
        s.pop();
    }
    s
}

/// True when two normalized path scopes overlap (exact match, wildcard, or ancestor/descendant).
pub fn path_prefix_overlaps(a: &str, b: &str) -> bool {
    let na = normalize_scope_path(a);
    let nb = normalize_scope_path(b);
    if na.is_empty() || nb.is_empty() || na == "*" || nb == "*" || na == "." || nb == "." {
        return true;
    }
    if na == nb {
        return true;
    }
    nb.starts_with(&format!("{na}/")) || na.starts_with(&format!("{nb}/"))
}

/// Determine whether two DAG nodes cannot safely execute at the same time.
pub fn nodes_conflict(
    a_mode: DagNodeExecMode,
    a_scope: &[String],
    b_mode: DagNodeExecMode,
    b_scope: &[String],
) -> bool {
    // Strictly read-only scouting windows never conflict with anything.
    if a_mode == DagNodeExecMode::ReadOnly || b_mode == DagNodeExecMode::ReadOnly {
        return false;
    }
    // Independent QA windows can run concurrently with each other, but serialize against live writers.
    if a_mode == DagNodeExecMode::QaVerify && b_mode == DagNodeExecMode::QaVerify {
        return false;
    }
    if a_mode == DagNodeExecMode::QaVerify || b_mode == DagNodeExecMode::QaVerify {
        return true;
    }
    // At most one direct main-checkout writer at a time.
    if a_mode == DagNodeExecMode::MainWrite && b_mode == DagNodeExecMode::MainWrite {
        return true;
    }
    // Two mutating nodes (worktree/worktree or worktree/main): require explicit disjoint scopes.
    if a_scope.is_empty() || b_scope.is_empty() {
        return true;
    }
    a_scope
        .iter()
        .any(|pa| b_scope.iter().any(|pb| path_prefix_overlaps(pa, pb)))
}

/// Select the maximal safe batch of `Ready` nodes from `dag` respecting `max_parallel` slots
/// and `write_scope` conflict rules.
pub fn select_dispatchable_wave_nodes(dag: &BoardDag, max_parallel: usize) -> WaveSelection {
    let cap = max_parallel.max(1);
    let running: Vec<&DagNode> = dag
        .nodes
        .iter()
        .filter(|n| n.status == DagNodeStatus::Running)
        .collect();
    let running_count = running.len();
    let mut available_slots = cap.saturating_sub(running_count);

    let mut active_scopes: Vec<(DagNodeExecMode, Vec<String>)> = running
        .iter()
        .map(|n| (n.exec_mode, n.write_scope.clone()))
        .collect();

    let mut selection = WaveSelection {
        selected: Vec::new(),
        skipped_conflict: Vec::new(),
        skipped_capacity: Vec::new(),
        running_count,
    };

    for node in dag
        .nodes
        .iter()
        .filter(|n| n.status == DagNodeStatus::Ready)
    {
        if available_slots == 0 {
            selection.skipped_capacity.push(node.id.clone());
            continue;
        }
        let conflicts = active_scopes.iter().any(|(mode, scope)| {
            nodes_conflict(*mode, scope, node.exec_mode, &node.write_scope)
        });
        if conflicts {
            selection.skipped_conflict.push(node.id.clone());
            continue;
        }
        active_scopes.push((node.exec_mode, node.write_scope.clone()));
        selection.selected.push(node.clone());
        available_slots -= 1;
    }

    selection
}

/// Parse extended node inputs into `(CreateDagNodeSpec, DagNodePlanMeta)` pairs.
pub(crate) fn parse_plan_node_specs(
    raw_nodes: &[PlanDagNodeInput],
    default_worktree_when_scoped: bool,
) -> Vec<(CreateDagNodeSpec, DagNodePlanMeta)> {
    raw_nodes
        .iter()
        .map(|item| {
            let scopes: Vec<String> = item
                .write_scope
                .iter()
                .map(|s| normalize_scope_path(s))
                .filter(|s| !s.is_empty())
                .collect();
            let exec_mode = match item
                .exec_mode
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                Some(raw) => DagNodeExecMode::parse(raw),
                None if default_worktree_when_scoped && !scopes.is_empty() => {
                    DagNodeExecMode::WorktreeWrite
                }
                None => DagNodeExecMode::MainWrite,
            };
            let spec = CreateDagNodeSpec {
                id: item.id.clone(),
                title: item.title.clone(),
                detail: item.detail.clone(),
                depends_on: item.depends_on.clone(),
            };
            let meta = DagNodePlanMeta {
                exec_mode,
                write_scope: scopes,
                capability: item
                    .capability
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToOwned::to_owned),
                target_model: item
                    .target_model
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToOwned::to_owned),
                verify_cmd: item
                    .verify_cmd
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToOwned::to_owned),
                max_retries: item
                    .max_retries
                    .map(|n| n.min(3))
                    .or(if default_worktree_when_scoped {
                        Some(1)
                    } else {
                        Some(0)
                    }),
            };
            (spec, meta)
        })
        .collect()
}

const SNAPSHOT_IGNORED_DIRS: &[&str] = &[
    ".git",
    ".astmora",
    "__pycache__",
    "target",
    "node_modules",
    ".venv",
    "venv",
    ".pytest_cache",
    ".mypy_cache",
    ".ruff_cache",
    "dist",
    "build",
];

fn collect_compact_workspace_files(base_cwd: &Path, max_entries: usize) -> Vec<String> {
    let mut files = Vec::new();
    let Ok(rd) = std::fs::read_dir(base_cwd) else {
        return files;
    };
    let mut top: Vec<_> = rd.flatten().collect();
    top.sort_by_key(|e| e.file_name());
    for entry in top {
        if files.len() >= max_entries {
            break;
        }
        let name = entry.file_name().to_string_lossy().to_string();
        if SNAPSHOT_IGNORED_DIRS.contains(&name.as_str()) {
            continue;
        }
        let path = entry.path();
        if path.is_dir() {
            let mut has_child = false;
            if let Ok(sub_rd) = std::fs::read_dir(&path) {
                let mut children: Vec<_> = sub_rd.flatten().collect();
                children.sort_by_key(|e| e.file_name());
                for child in children {
                    if files.len() >= max_entries {
                        break;
                    }
                    let cname = child.file_name().to_string_lossy().to_string();
                    if SNAPSHOT_IGNORED_DIRS.contains(&cname.as_str()) {
                        continue;
                    }
                    has_child = true;
                    let rel = if child.path().is_dir() {
                        format!("{name}/{cname}/")
                    } else {
                        format!("{name}/{cname}")
                    };
                    files.push(rel);
                }
            }
            if !has_child && files.len() < max_entries {
                files.push(format!("{name}/"));
            }
        } else {
            files.push(name);
        }
    }
    files
}

/// Build a compact XML snapshot of the workspace file tree + README head for zero-round-trip
/// Plan Mode Drafting (avoids wasting Round 0–2 on `bash`/`glob`/`read` probes).
pub(crate) fn build_workspace_snapshot_xml(base_cwd: &Path) -> String {
    let files = collect_compact_workspace_files(base_cwd, 40);
    let mut out = String::from("<workspace-snapshot>\n");
    out.push_str(&format!("cwd: {}\n", base_cwd.display()));
    if files.is_empty() {
        out.push_str("files: (empty workspace)\n");
    } else {
        out.push_str("files:\n");
        for f in &files {
            out.push_str(&format!("  - {f}\n"));
        }
    }
    let readme = base_cwd.join("README.md");
    if let Ok(content) = std::fs::read_to_string(&readme) {
        let trimmed = content.trim();
        if !trimmed.is_empty() {
            let snippet: String = trimmed.chars().take(1200).collect();
            out.push_str("README.md:\n");
            out.push_str(&snippet);
            if trimmed.chars().count() > 1200 {
                out.push_str("\n...(truncated)");
            }
            out.push('\n');
        }
    }
    out.push_str("</workspace-snapshot>");
    out
}

fn load_upstream_contract_files(dag: &BoardDag, node: &DagNode, base_cwd: &Path) -> Vec<(String, String)> {
    const MAX_TOTAL_BYTES: usize = 10_240;
    const MAX_FILE_BYTES: usize = 6_144;
    let mut loaded = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let mut budget = MAX_TOTAL_BYTES;
    for dep_id in &node.depends_on {
        let Some(dep) = dag.nodes.iter().find(|n| n.id == *dep_id) else {
            continue;
        };
        for raw_scope in &dep.write_scope {
            let rel = normalize_scope_path(raw_scope);
            if rel.is_empty() || rel == "*" || !seen.insert(rel.clone()) {
                continue;
            }
            let full = base_cwd.join(&rel);
            if !full.is_file() || budget == 0 {
                continue;
            }
            let Ok(text) = std::fs::read_to_string(&full) else {
                continue;
            };
            let take_limit = budget.min(MAX_FILE_BYTES);
            let snippet = if text.len() <= take_limit {
                text
            } else {
                let mut end = take_limit;
                while end > 0 && !text.is_char_boundary(end) {
                    end -= 1;
                }
                format!("{}\n...(truncated)", &text[..end])
            };
            budget = budget.saturating_sub(snippet.len());
            loaded.push((rel, snippet));
        }
    }
    loaded
}

fn build_wave_node_goal(dag: &BoardDag, node: &DagNode, base_cwd: &Path) -> String {
    let mut parts = vec![format!(
        "[Plan Wave Node `{}` / DAG `{}`] {}",
        node.id, dag.id, node.title
    )];
    if !dag.title.trim().is_empty() {
        parts.push(format!("- Overall Plan: {}", dag.title.trim()));
    }
    if !dag.detail.trim().is_empty() {
        let brief: String = dag.detail.trim().chars().take(1200).collect();
        parts.push(format!("- Shared Architecture Contract:\n{brief}"));
    }
    if !node.detail.trim().is_empty() {
        parts.push(format!("- Task Specification:\n{}", node.detail.trim()));
    }
    let ws_files = collect_compact_workspace_files(base_cwd, 30);
    if !ws_files.is_empty() {
        parts.push(format!("- Workspace Files: {}", ws_files.join(", ")));
    }
    if !node.verify_cmd.trim().is_empty() {
        parts.push(format!(
            "- Kernel Merge Gate (`verify_cmd`): `{}` (must pass before auto-merge to HEAD).",
            node.verify_cmd.trim()
        ));
    }
    if node.retry_count > 0 && !node.result_summary.trim().is_empty() {
        parts.push(format!(
            "- Previous Attempt Failed (auto-retry {}/{}):\n  {}\n  Fix the exact root cause above cleanly on this retry.",
            node.retry_count,
            node.max_retries,
            node.result_summary.trim()
        ));
    }
    match node.exec_mode {
        DagNodeExecMode::ReadOnly => {
            parts.push(
                "- Execution Mode: `read_only` scouting window. Inspect files/symbols only, never modify files, and return a concise structured summary (key files, line ranges, contracts, risks)."
                    .to_owned(),
            );
        }
        DagNodeExecMode::WorktreeWrite => {
            let scope_text = if node.write_scope.is_empty() {
                "(assigned scope)".to_owned()
            } else {
                node.write_scope.join(", ")
            };
            parts.push(format!(
                "- Execution Mode: `worktree_write` isolated Git worktree (KERNEL-FENCED to `write_scope`: `{scope_text}`).\n\
                   1) ONLY create/edit files inside `{scope_text}` (out-of-scope writes are blocked by the kernel).\n\
                   2) Workspace files and upstream contract source code are ALREADY pre-loaded below — write your complete file directly on Round 0.\n\
                   3) NEVER inspect sibling `.astmora/worktrees/*` dirs, NEVER run `git log`/`git branch`/`git commit`/`rm -rf __pycache__`, and NEVER build `/tmp` integration test harnesses (the kernel auto-excludes build caches, auto-commits, auto-merges, and runs integration tests in the QA wave).\n\
                   4) Run at most one quick syntax/import check (`python3 -m py_compile` / `cargo check`), then call `session_done` immediately (target 2–3 tool rounds total)."
            ));
        }
        DagNodeExecMode::MainWrite => {
            let scope_text = if node.write_scope.is_empty() {
                "(main workspace)".to_owned()
            } else {
                node.write_scope.join(", ")
            };
            parts.push(format!(
                "- Execution Mode: `main_write` serialized window on scope `{scope_text}`. Complete cleanly and concisely in minimal rounds."
            ));
        }
        DagNodeExecMode::QaVerify => {
            parts.push(
                "- Execution Mode: `qa_verify` independent acceptance window on merged main checkout. Write the requested test suite (if not yet present), run the real build/test/CLI verification command once, fix any genuine defect directly and re-verify once, then finish concisely (<= 8 tool rounds; do NOT loop on redundant re-checks or write unrequested markdown report files)."
                    .to_owned(),
            );
        }
    }
    if !node.depends_on.is_empty() {
        let mut upstream_lines = Vec::new();
        for dep_id in &node.depends_on {
            if let Some(dep) = dag.nodes.iter().find(|n| n.id == *dep_id) {
                let summary = if dep.result_summary.trim().is_empty() {
                    "(completed)".to_owned()
                } else {
                    dep.result_summary.trim().to_owned()
                };
                upstream_lines.push(format!("  - `{}` ({}): {}", dep.id, dep.title, summary));
            }
        }
        if !upstream_lines.is_empty() {
            parts.push(format!(
                "- Completed Upstream Dependencies:\n{}",
                upstream_lines.join("\n")
            ));
        }
        let contract_files = load_upstream_contract_files(dag, node, base_cwd);
        if !contract_files.is_empty() {
            let mut block = String::from(
                "- Pre-Loaded Upstream Contract Files (already injected — do NOT re-read):",
            );
            for (rel, content) in contract_files {
                block.push_str(&format!("\n--- FILE: {rel} ---\n{content}\n--- END FILE ---"));
            }
            parts.push(block);
        }
    }
    parts.join("\n")
}

impl Runtime {
    fn wave_dispatch_mutex(&self, dag_id: &str) -> std::sync::Arc<tokio::sync::Mutex<()>> {
        let mut guard = self
            .wave_dispatch_locks
            .lock()
            .expect("wave dispatch locks poisoned");
        guard
            .entry(dag_id.to_owned())
            .or_insert_with(|| std::sync::Arc::new(tokio::sync::Mutex::new(())))
            .clone()
    }

    /// Built-in `plan_mode` tool for entering, submitting, approving, dispatching, inspecting, or
    /// exiting multi-window Wave-DAG Plan Mode.
    #[allow(clippy::too_many_arguments)]
    pub(in crate::runtime) async fn exec_plan_mode(
        &self,
        agent: &AgentConfig,
        session: &HotSession,
        args: &Value,
        base_cwd: &Path,
        events: Option<mpsc::UnboundedSender<RuntimeEvent>>,
        cancel_rx: &mut watch::Receiver<bool>,
        collab_trace: &CollabTrace,
    ) -> ToolExecutionOutput {
        if session.kind != SessionKind::Main {
            return ToolExecutionOutput::err(
                "`plan_mode` is only available on Main sessions; sub-windows execute assigned nodes and return via `session_done`.",
            );
        }

        let action = args
            .get("action")
            .and_then(Value::as_str)
            .unwrap_or("status")
            .trim()
            .to_ascii_lowercase();
        let router_cfg = self.decision_router_config();

        match action.as_str() {
            "status" => {
                let state = self
                    .board
                    .get_plan_state(&agent.id, &session.id)
                    .unwrap_or_else(|_| SessionPlanState::inactive(&agent.id, &session.id));
                let dag = state
                    .active_dag_id
                    .as_deref()
                    .and_then(|id| self.board.get_dag(id).ok().flatten());
                ToolExecutionOutput::ok_json(json!({
                    "ok": true,
                    "action": "status",
                    "plan_state": state,
                    "dag": dag,
                }))
            }
            "enter" => {
                let auto_execute = args
                    .get("auto_execute")
                    .and_then(Value::as_bool)
                    .unwrap_or(router_cfg.plan_auto_execute);
                let max_parallel = args
                    .get("max_parallel_windows")
                    .and_then(Value::as_u64)
                    .map(|n| (n as usize).clamp(1, super::decision_router::MAX_PLAN_PARALLEL_WINDOWS))
                    .unwrap_or(router_cfg.plan_max_parallel_windows);
                let state = SessionPlanState {
                    agent_id: agent.id.clone(),
                    session_id: session.id.clone(),
                    phase: SessionPlanPhase::Drafting,
                    active_dag_id: None,
                    auto_execute,
                    max_parallel_windows: max_parallel,
                    updated_at: chrono::Utc::now(),
                };
                match self.board.set_plan_state(&state) {
                    Ok(saved) => {
                        let _ = self
                            .sessions
                            .activate_tool_groups(
                                &agent.id,
                                &session.id,
                                &["parallel".to_owned(), "orchestration".to_owned()],
                            )
                            .await;
                        let _ = self.archive.record_event(
                            &agent.id,
                            &session.id,
                            "plan_mode_entered",
                            &json!({
                                "phase": saved.phase.as_str(),
                                "auto_execute": saved.auto_execute,
                                "max_parallel_windows": saved.max_parallel_windows,
                            }),
                        );
                        ToolExecutionOutput::ok_json(json!({
                            "ok": true,
                            "action": "enter",
                            "plan_state": saved,
                            "note": "Entered Plan Mode (Drafting, read-only locked). Use parallel `session_open(read_only=true, background=true)` scouts to investigate disjoint modules, then call `plan_mode(action=\"submit\", ...)`."
                        }))
                    }
                    Err(e) => ToolExecutionOutput::err(e.to_string()),
                }
            }
            "submit" => {
                let Some(title) = args
                    .get("title")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                else {
                    return ToolExecutionOutput::err(
                        "`plan_mode(action=\"submit\")` requires `title`",
                    );
                };
                let raw_nodes: Vec<PlanDagNodeInput> = args
                    .get("nodes")
                    .and_then(|v| serde_json::from_value(v.clone()).ok())
                    .unwrap_or_default();
                if raw_nodes.is_empty() {
                    return ToolExecutionOutput::err(
                        "`plan_mode(action=\"submit\")` requires non-empty `nodes` array",
                    );
                }

                let existing_state = self
                    .board
                    .get_plan_state(&agent.id, &session.id)
                    .unwrap_or_else(|_| SessionPlanState::inactive(&agent.id, &session.id));
                let auto_execute = args
                    .get("auto_execute")
                    .and_then(Value::as_bool)
                    .unwrap_or(if existing_state.phase.is_active() {
                        existing_state.auto_execute
                    } else {
                        router_cfg.plan_auto_execute
                    });
                let max_parallel = args
                    .get("max_parallel_windows")
                    .and_then(Value::as_u64)
                    .map(|n| (n as usize).clamp(1, super::decision_router::MAX_PLAN_PARALLEL_WINDOWS))
                    .unwrap_or(if existing_state.phase.is_active() {
                        existing_state.max_parallel_windows
                    } else {
                        router_cfg.plan_max_parallel_windows
                    });

                let parsed = parse_plan_node_specs(&raw_nodes, true);
                for (spec, meta) in &parsed {
                    if let Some(cmd) = meta.verify_cmd.as_deref() {
                        if let Err(reason) = self.check_verify_cmd_security(cmd, base_cwd) {
                            return ToolExecutionOutput::err(format!(
                                "rejected unsafe `verify_cmd` on node `{}`: {reason}",
                                spec.id.as_deref().unwrap_or(&spec.title)
                            ));
                        }
                    }
                }
                let create_specs: Vec<CreateDagNodeSpec> =
                    parsed.iter().map(|(s, _)| s.clone()).collect();
                let dag = match self.create_dag(
                    CreateDagRequest {
                        id: None,
                        title: title.to_owned(),
                        detail: args
                            .get("detail")
                            .and_then(Value::as_str)
                            .map(ToOwned::to_owned),
                        owner_agent_id: agent.id.clone(),
                        session_id: session.id.clone(),
                        nodes: create_specs,
                    },
                    events.as_ref(),
                ) {
                    Ok(d) => d,
                    Err(e) => return ToolExecutionOutput::err(e.to_string()),
                };

                for (node, (_, meta)) in dag.nodes.iter().zip(parsed.iter()) {
                    let _ = self.board.set_dag_node_plan_meta(&dag.id, &node.id, meta);
                }
                let refreshed_dag = self
                    .board
                    .get_dag(&dag.id)
                    .ok()
                    .flatten()
                    .unwrap_or(dag);

                let target_phase = if auto_execute {
                    SessionPlanPhase::Executing
                } else {
                    SessionPlanPhase::AwaitingApproval
                };
                let plan_state = SessionPlanState {
                    agent_id: agent.id.clone(),
                    session_id: session.id.clone(),
                    phase: target_phase,
                    active_dag_id: Some(refreshed_dag.id.clone()),
                    auto_execute,
                    max_parallel_windows: max_parallel,
                    updated_at: chrono::Utc::now(),
                };
                let saved_state = match self.board.set_plan_state(&plan_state) {
                    Ok(s) => s,
                    Err(e) => return ToolExecutionOutput::err(e.to_string()),
                };

                let _ = self.archive.record_event(
                    &agent.id,
                    &session.id,
                    "plan_submitted",
                    &json!({
                        "dag_id": refreshed_dag.id,
                        "node_count": refreshed_dag.nodes.len(),
                        "auto_execute": auto_execute,
                        "max_parallel_windows": max_parallel,
                        "phase": saved_state.phase.as_str(),
                    }),
                );

                if auto_execute {
                    match self
                        .dispatch_ready_dag_wave(
                            agent,
                            session,
                            &refreshed_dag.id,
                            max_parallel,
                            base_cwd,
                            events,
                            cancel_rx,
                            collab_trace,
                        )
                        .await
                    {
                        Ok(report) => ToolExecutionOutput::ok_json(json!({
                            "ok": true,
                            "action": "submit",
                            "plan_state": saved_state,
                            "dag": self.board.get_dag(&refreshed_dag.id).ok().flatten().unwrap_or(refreshed_dag),
                            "wave_dispatch": report,
                            "note": "Plan submitted and auto-executing: ready nodes dispatched in parallel. Wait for automatic fork callbacks rather than polling."
                        })),
                        Err(e) => ToolExecutionOutput::ok_json(json!({
                            "ok": true,
                            "action": "submit",
                            "plan_state": saved_state,
                            "dag": refreshed_dag,
                            "wave_dispatch_error": e,
                        })),
                    }
                } else {
                    ToolExecutionOutput::ok_json(json!({
                        "ok": true,
                        "action": "submit",
                        "plan_state": saved_state,
                        "dag": refreshed_dag,
                        "note": "Plan submitted and awaiting approval (`auto_execute=false`). Call `plan_mode(action=\"approve\")` once confirmed."
                    }))
                }
            }
            "approve" | "dispatch" => {
                let existing = self
                    .board
                    .get_plan_state(&agent.id, &session.id)
                    .unwrap_or_else(|_| SessionPlanState::inactive(&agent.id, &session.id));
                let Some(dag_id) = args
                    .get("dag_id")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToOwned::to_owned)
                    .or(existing.active_dag_id.clone())
                else {
                    return ToolExecutionOutput::err(
                        "no active plan DAG found; pass `dag_id` or call `plan_mode(action=\"submit\", ...)` first",
                    );
                };
                let max_parallel = args
                    .get("max_parallel_windows")
                    .and_then(Value::as_u64)
                    .map(|n| (n as usize).clamp(1, super::decision_router::MAX_PLAN_PARALLEL_WINDOWS))
                    .unwrap_or(existing.max_parallel_windows);
                let updated_state = SessionPlanState {
                    agent_id: agent.id.clone(),
                    session_id: session.id.clone(),
                    phase: SessionPlanPhase::Executing,
                    active_dag_id: Some(dag_id.clone()),
                    auto_execute: true,
                    max_parallel_windows: max_parallel,
                    updated_at: chrono::Utc::now(),
                };
                let saved = match self.board.set_plan_state(&updated_state) {
                    Ok(s) => s,
                    Err(e) => return ToolExecutionOutput::err(e.to_string()),
                };
                match self
                    .dispatch_ready_dag_wave(
                        agent,
                        session,
                        &dag_id,
                        max_parallel,
                        base_cwd,
                        events,
                        cancel_rx,
                        collab_trace,
                    )
                    .await
                {
                    Ok(report) => ToolExecutionOutput::ok_json(json!({
                        "ok": true,
                        "action": action,
                        "plan_state": saved,
                        "wave_dispatch": report,
                    })),
                    Err(e) => ToolExecutionOutput::err(e),
                }
            }
            "exit" | "cancel" => {
                let _ = self.board.clear_plan_state(&agent.id, &session.id);
                let _ = self.archive.record_event(
                    &agent.id,
                    &session.id,
                    "plan_mode_exited",
                    &json!({ "action": action }),
                );
                ToolExecutionOutput::ok_json(json!({
                    "ok": true,
                    "action": action,
                    "plan_state": SessionPlanState::inactive(&agent.id, &session.id),
                }))
            }
            other => ToolExecutionOutput::err(format!(
                "unknown plan_mode action `{other}` (expected status|enter|submit|approve|dispatch|exit)"
            )),
        }
    }

    /// Dispatch all currently conflict-free `Ready` nodes for `dag_id` in parallel background
    /// `session_open` windows up to `max_parallel_windows`.
    #[allow(clippy::too_many_arguments)]
    pub(in crate::runtime) async fn dispatch_ready_dag_wave(
        &self,
        agent: &AgentConfig,
        parent_session: &HotSession,
        dag_id: &str,
        max_parallel_windows: usize,
        base_cwd: &Path,
        events: Option<mpsc::UnboundedSender<RuntimeEvent>>,
        cancel_rx: &mut watch::Receiver<bool>,
        collab_trace: &CollabTrace,
    ) -> Result<WaveDispatchReport, String> {
        let dag_mutex = self.wave_dispatch_mutex(dag_id);
        let _lock_guard = dag_mutex.lock().await;

        let Some(dag) = self
            .board
            .get_dag(dag_id)
            .map_err(|e| format!("load dag `{dag_id}`: {e}"))?
        else {
            return Err(format!("DAG not found: {dag_id}"));
        };
        if dag.status != DagStatus::Active {
            return Ok(WaveDispatchReport {
                dag_id: dag_id.to_owned(),
                max_parallel_windows,
                ..WaveDispatchReport::default()
            });
        }

        let selection = select_dispatchable_wave_nodes(&dag, max_parallel_windows);
        let mut report = WaveDispatchReport {
            dag_id: dag_id.to_owned(),
            max_parallel_windows,
            running_before: selection.running_count,
            dispatched_nodes: Vec::new(),
            skipped_conflict: selection.skipped_conflict,
            skipped_capacity: selection.skipped_capacity,
            errors: Vec::new(),
        };

        let repo_supports_worktree = is_git_repo_dir(base_cwd);
        let router_cfg = self.decision_router_config();
        for node in selection.selected {
            let goal = build_wave_node_goal(&dag, &node, base_cwd);
            let is_read_only = node.exec_mode == DagNodeExecMode::ReadOnly;
            let use_worktree =
                node.exec_mode == DagNodeExecMode::WorktreeWrite && repo_supports_worktree;
            let resolved_model = if node.retry_count > 0 {
                router_cfg
                    .plan_retry_model
                    .as_deref()
                    .map(str::trim)
                    .filter(|m| !m.is_empty())
                    .map(ToOwned::to_owned)
                    .or_else(|| {
                        if !node.target_model.trim().is_empty() {
                            Some(node.target_model.trim().to_owned())
                        } else {
                            router_cfg
                                .model_for_wave_mode(node.exec_mode)
                                .map(ToOwned::to_owned)
                        }
                    })
            } else if !node.target_model.trim().is_empty() {
                Some(node.target_model.trim().to_owned())
            } else {
                router_cfg
                    .model_for_wave_mode(node.exec_mode)
                    .map(ToOwned::to_owned)
            };
            let mut open_args = json!({
                "goal": goal,
                "background": true,
                "callback": true,
                "dag_id": dag.id,
                "dag_node_id": node.id,
                "read_only": is_read_only,
                "worktree": use_worktree,
                "inherit_context": false,
            });
            if !node.capability.trim().is_empty() {
                open_args["capability"] = Value::String(node.capability.clone());
            }
            if let Some(ref model_id) = resolved_model {
                open_args["model"] = Value::String(model_id.clone());
            }
            let out = self
                .exec_session_open(
                    agent,
                    parent_session,
                    &open_args,
                    base_cwd,
                    events.clone(),
                    cancel_rx,
                    collab_trace,
                )
                .await;
            if out.ok {
                let sid = serde_json::from_str::<Value>(&out.content)
                    .ok()
                    .and_then(|v| {
                        v.get("session_id")
                            .and_then(Value::as_str)
                            .map(ToOwned::to_owned)
                    });
                report.dispatched_nodes.push(WaveDispatchedNode {
                    node_id: node.id,
                    title: node.title,
                    exec_mode: node.exec_mode,
                    worktree: use_worktree,
                    read_only: is_read_only,
                    session_id: sid,
                    model: resolved_model,
                });
            } else {
                report
                    .errors
                    .push(format!("node `{}`: {}", node.id, out.content));
            }
        }

        if !report.dispatched_nodes.is_empty() || !report.errors.is_empty() {
            let _ = self.archive.record_event(
                &agent.id,
                &parent_session.id,
                "dag_wave_dispatched",
                &json!({
                    "dag_id": dag_id,
                    "dispatched": report.dispatched_nodes.len(),
                    "nodes": report.dispatched_nodes.iter().map(|n| json!({
                        "id": n.node_id,
                        "mode": n.exec_mode,
                        "worktree": n.worktree,
                        "session_id": n.session_id,
                        "model": n.model,
                    })).collect::<Vec<_>>(),
                    "skipped_conflict": report.skipped_conflict,
                    "skipped_capacity": report.skipped_capacity,
                    "errors": report.errors,
                }),
            );
        }

        Ok(report)
    }

    /// Validate an automated Plan Wave `verify_cmd` against the runtime's `bash` security policy
    /// (capped downward at `WorkspaceWrite` so a gate command can never run with `DangerFullAccess`).
    /// Only commands receiving `GuardVerdict::Allow` may execute unattended.
    pub(in crate::runtime) fn check_verify_cmd_security(
        &self,
        cmd: &str,
        target_cwd: &Path,
    ) -> Result<(), String> {
        let trimmed = cmd.trim();
        if trimmed.is_empty() {
            return Ok(());
        }
        let mut gate_policy = self.security_policy();
        if gate_policy.mode == super::security::PermissionMode::DangerFullAccess {
            gate_policy.mode = super::security::PermissionMode::WorkspaceWrite;
        }
        gate_policy.protect_runtime_data = true;
        gate_policy.protect_sensitive_paths = true;
        let verdict = super::security::evaluate_tool_security(
            &gate_policy,
            "bash",
            &json!({ "command": trimmed }),
            target_cwd,
            target_cwd,
            self.agents.paths().data_dir(),
        );
        match verdict {
            super::security::GuardVerdict::Allow { .. } => Ok(()),
            super::security::GuardVerdict::Deny { reason, .. } => Err(format!(
                "blocked by security policy (`{trimmed}`): {reason}"
            )),
            super::security::GuardVerdict::AskApproval { reason, .. } => Err(format!(
                "requires interactive approval and cannot auto-run as verify_cmd (`{trimmed}`): {reason}"
            )),
        }
    }

    /// Run pre-merge gates inside the node's worktree (or checkout) BEFORE merging onto `HEAD`
    /// and unlocking downstream waves:
    /// 1) Actual Git `changed_files` vs declared `write_scope` check (closes `bash` redirect/sed drift).
    /// 2) Security-checked `verify_cmd` execution with 60s timeout.
    /// Returns `Err(diagnostic)` on any violation so broken or drifted outputs never pollute `HEAD`.
    pub(in crate::runtime) async fn run_plan_wave_verify_gate(
        &self,
        fork_session_id: &str,
        dag_id: Option<&str>,
        dag_node_id: Option<&str>,
        fallback_cwd: &Path,
    ) -> Result<Option<String>, String> {
        let (Some(did), Some(nid)) = (dag_id, dag_node_id) else {
            return Ok(None);
        };
        let Ok(Some(dag)) = self.board.get_dag(did) else {
            return Ok(None);
        };
        let Some(node) = dag.nodes.iter().find(|n| n.id == nid) else {
            return Ok(None);
        };

        // Gate 1: Verify actual Git changed files inside a `worktree_write` fork stay strictly
        // within declared `write_scope` (closes out-of-scope writes made via `bash` / scripts).
        if node.exec_mode == DagNodeExecMode::WorktreeWrite
            && !node.write_scope.is_empty()
            && !node
                .write_scope
                .iter()
                .any(|s| normalize_scope_path(s) == "*")
        {
            if let Ok((_rec, diffs)) = self.worktrees.diff_worktree(fork_session_id) {
                let out_of_scope: Vec<String> = diffs
                    .iter()
                    .map(|d| normalize_scope_path(&d.path))
                    .filter(|rel| {
                        !rel.is_empty()
                            && !node.write_scope.iter().any(|scope| {
                                let s = normalize_scope_path(scope);
                                s == "*" || rel == &s || rel.starts_with(&format!("{s}/"))
                            })
                    })
                    .collect();
                if !out_of_scope.is_empty() {
                    let _ = self.archive.record_event(
                        &dag.owner_agent_id,
                        fork_session_id,
                        "security_audit",
                        &json!({
                            "action": "blocked_wave_merge_scope_drift",
                            "dag_id": did,
                            "node_id": nid,
                            "write_scope": node.write_scope,
                            "out_of_scope_files": out_of_scope,
                        }),
                    );
                    return Err(format!(
                        "Plan Wave Merge Scope Fence FAILED: node `{nid}` modified file(s) outside declared write_scope {:?}: {} (strictly confine ALL file mutations, including bash commands, to your write_scope)",
                        node.write_scope,
                        out_of_scope.join(", ")
                    ));
                }
            }
        }

        // Gate 2: Security-checked `verify_cmd` execution inside worktree / checkout.
        let cmd = node.verify_cmd.trim();
        if cmd.is_empty() {
            return Ok(None);
        }
        let target_cwd = self
            .worktrees
            .worktree_root_for_session(fork_session_id)
            .unwrap_or_else(|| fallback_cwd.to_path_buf());
        if let Err(sec_err) = self.check_verify_cmd_security(cmd, &target_cwd) {
            let _ = self.archive.record_event(
                &dag.owner_agent_id,
                fork_session_id,
                "security_audit",
                &json!({
                    "action": "blocked_verify_cmd",
                    "dag_id": did,
                    "node_id": nid,
                    "verify_cmd": cmd,
                    "reason": sec_err,
                }),
            );
            return Err(format!("Plan Wave Verify Gate SECURITY BLOCKED: {sec_err}"));
        }
        let exec_fut = tokio::process::Command::new("sh")
            .args(["-c", cmd])
            .current_dir(&target_cwd)
            .output();
        match tokio::time::timeout(std::time::Duration::from_secs(60), exec_fut).await {
            Ok(Ok(out)) if out.status.success() => Ok(Some(format!(
                "\n[Plan Wave Verify Gate PASS: `{cmd}`]"
            ))),
            Ok(Ok(out)) => {
                let code = out.status.code().unwrap_or(-1);
                let stderr = String::from_utf8_lossy(&out.stderr).trim().to_owned();
                let stdout = String::from_utf8_lossy(&out.stdout).trim().to_owned();
                let detail = if !stderr.is_empty() { stderr } else { stdout };
                let snippet: String = detail.chars().take(600).collect();
                Err(format!(
                    "Plan Wave Verify Gate FAILED (`{cmd}`, exit={code}): {snippet}"
                ))
            }
            Ok(Err(e)) => Err(format!("Plan Wave Verify Gate spawn failed (`{cmd}`): {e}")),
            Err(_) => Err(format!(
                "Plan Wave Verify Gate timed out after 60s (`{cmd}`)"
            )),
        }
    }

    /// Automatically retry a failed Plan Mode Wave node when `retry_count < max_retries`.
    /// Discards any dirty failed worktree so the retry begins cleanly from `HEAD`, records an
    /// audit event, and immediately triggers wave dispatch with the failure diagnostic injected.
    #[allow(clippy::too_many_arguments)]
    pub(in crate::runtime) fn maybe_auto_retry_failed_wave_node(
        &self,
        agent: AgentConfig,
        parent_session_id: String,
        fork_session_id: &str,
        dag_id: &str,
        dag_node_id: &str,
        err_summary: &str,
    ) -> bool {
        let Ok(Some(plan_state)) = self.board.find_plan_state_by_dag(dag_id) else {
            return false;
        };
        if !plan_state.auto_execute || plan_state.phase != SessionPlanPhase::Executing {
            return false;
        }
        let compact_err = super::board_ops::compact_one_line(err_summary, 360);
        let Ok(Some(retried)) = self.board.retry_dag_node(dag_id, dag_node_id, &compact_err) else {
            return false;
        };
        if let Some(wt_root) = self.worktrees.worktree_root_for_session(fork_session_id) {
            self.lsp.shutdown_workspace_background(wt_root);
        }
        let _ = self.worktrees.discard(fork_session_id, true);
        let _ = self.archive.record_event(
            &plan_state.agent_id,
            &plan_state.session_id,
            "dag_node_auto_retried",
            &json!({
                "dag_id": dag_id,
                "node_id": dag_node_id,
                "retry_count": retried.retry_count,
                "max_retries": retried.max_retries,
                "previous_error": compact_err,
            }),
        );
        self.schedule_next_wave_after_dag_finish(agent, parent_session_id, dag_id, false);
        true
    }

    /// Attempt automatic merge of an isolated `worktree_write` fork into the main checkout
    /// when it belongs to an auto-executing Plan Mode DAG. Returns an optional status note to
    /// append to the fork's completion summary.
    pub(in crate::runtime) fn maybe_auto_merge_plan_worktree(
        &self,
        fork_session_id: &str,
        dag_id: Option<&str>,
        dag_node_id: Option<&str>,
    ) -> Option<String> {
        let (did, nid) = (dag_id?, dag_node_id?);
        let plan_state = self.board.find_plan_state_by_dag(did).ok().flatten()?;
        if !plan_state.auto_execute || plan_state.phase != SessionPlanPhase::Executing {
            return None;
        }
        let dag = self.board.get_dag(did).ok().flatten()?;
        let node = dag.nodes.iter().find(|n| n.id == nid)?;
        if node.exec_mode != DagNodeExecMode::WorktreeWrite {
            return None;
        }
        self.worktrees.get(fork_session_id)?;
        // Prefer an atomic `--no-ff` merge commit when the main repo index has no pre-existing
        // user-staged edits so `HEAD` advances and downstream Wave worktrees automatically inherit
        // upstream Wave outputs (e.g. Wave 0 shared contracts). Fall back to `--squash` when the
        // user already has unrelated staged edits in the index.
        if let Some(wt_root) = self.worktrees.worktree_root_for_session(fork_session_id) {
            self.lsp.shutdown_workspace_background(wt_root);
        }
        let use_squash = self.worktrees.has_staged_changes_in_repo(fork_session_id);
        match self.worktrees.merge_into_main(fork_session_id, use_squash) {
            Ok(merged) => Some(format!(
                "\n[Plan Wave Auto-Merge: worktree `{}` (`{}`) 已自动合流至主工作区（{} 个文件）: {}]",
                merged.worktree_id,
                merged.branch,
                merged.changed_files.len(),
                merged.summary
            )),
            Err(err) => Some(format!(
                "\n[Plan Wave Auto-Merge 冲突/跳过: {err}；worktree 已保留供审阅与手动合流]"
            )),
        }
    }

    /// Trigger the next parallel wave (or clear Plan Mode state when archived) after a DAG node
    /// finishes inside a background Fork window.
    pub(in crate::runtime) fn schedule_next_wave_after_dag_finish(
        &self,
        agent: AgentConfig,
        parent_session_id: String,
        dag_id: &str,
        dag_auto_archived: bool,
    ) {
        let Ok(Some(plan_state)) = self.board.find_plan_state_by_dag(dag_id) else {
            return;
        };
        if dag_auto_archived {
            let _ = self
                .board
                .clear_plan_state(&plan_state.agent_id, &plan_state.session_id);
            let _ = self.archive.record_event(
                &plan_state.agent_id,
                &plan_state.session_id,
                "plan_mode_completed",
                &json!({ "dag_id": dag_id }),
            );
            return;
        }
        if !plan_state.auto_execute || plan_state.phase != SessionPlanPhase::Executing {
            return;
        }

        let runtime = self.clone();
        let dag_id_owned = dag_id.to_owned();
        let max_parallel = plan_state.max_parallel_windows;
        let target_parent_sid = if plan_state.session_id.is_empty() {
            parent_session_id
        } else {
            plan_state.session_id
        };
        tokio::spawn(async move {
            let Ok(parent_session) = runtime
                .sessions
                .get(&agent.id, &target_parent_sid)
                .await
            else {
                return;
            };
            let base_cwd = runtime.resolve_session_cwd(&agent, &parent_session);
            let (_tx, mut cancel_rx) = watch::channel(false);
            let _ = runtime
                .dispatch_ready_dag_wave(
                    &agent,
                    &parent_session,
                    &dag_id_owned,
                    max_parallel,
                    &base_cwd,
                    None,
                    &mut cancel_rx,
                    &CollabTrace::default(),
                )
                .await;
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::BoardStore;

    #[test]
    fn scope_prefix_overlap_handles_nested_and_sibling_paths() {
        assert!(path_prefix_overlaps("src/runtime", "src/runtime/fork.rs"));
        assert!(path_prefix_overlaps("./src/runtime/", "src/runtime/"));
        assert!(path_prefix_overlaps("*", "src/anything.rs"));
        assert!(!path_prefix_overlaps("src/runtime", "src/runtime_ext"));
        assert!(!path_prefix_overlaps("astmora-core/src", "astmora-app/server/src"));
    }

    #[test]
    fn wave_scheduler_selects_up_to_five_disjoint_worktree_nodes_and_blocks_conflicts() {
        let store = BoardStore::open_in_memory().expect("board");
        let dag = store
            .create_dag(CreateDagRequest {
                id: Some("dag_wave_test".into()),
                title: "Multi-module feature".into(),
                detail: None,
                owner_agent_id: "eng".into(),
                session_id: "main".into(),
                nodes: vec![
                    CreateDagNodeSpec {
                        id: Some("n1".into()),
                        title: "Core module".into(),
                        detail: None,
                        depends_on: vec![],
                    },
                    CreateDagNodeSpec {
                        id: Some("n2".into()),
                        title: "Core sub-file conflict".into(),
                        detail: None,
                        depends_on: vec![],
                    },
                    CreateDagNodeSpec {
                        id: Some("n3".into()),
                        title: "Server module".into(),
                        detail: None,
                        depends_on: vec![],
                    },
                    CreateDagNodeSpec {
                        id: Some("n4".into()),
                        title: "Frontend module".into(),
                        detail: None,
                        depends_on: vec![],
                    },
                    CreateDagNodeSpec {
                        id: Some("n5".into()),
                        title: "Docs module".into(),
                        detail: None,
                        depends_on: vec![],
                    },
                    CreateDagNodeSpec {
                        id: Some("n6".into()),
                        title: "CLI module".into(),
                        detail: None,
                        depends_on: vec![],
                    },
                    CreateDagNodeSpec {
                        id: Some("n7".into()),
                        title: "Extra module beyond cap".into(),
                        detail: None,
                        depends_on: vec![],
                    },
                    CreateDagNodeSpec {
                        id: Some("qa".into()),
                        title: "Final QA".into(),
                        detail: None,
                        depends_on: vec!["n1".into(), "n3".into()],
                    },
                ],
            })
            .expect("create dag");

        let metas = [
            ("n1", DagNodeExecMode::WorktreeWrite, vec!["astmora-core/src"]),
            (
                "n2",
                DagNodeExecMode::WorktreeWrite,
                vec!["astmora-core/src/runtime/turn_loop.rs"],
            ),
            ("n3", DagNodeExecMode::WorktreeWrite, vec!["astmora-app/server/src"]),
            ("n4", DagNodeExecMode::WorktreeWrite, vec!["astmora-app/clients/app/src"]),
            ("n5", DagNodeExecMode::WorktreeWrite, vec!["docs"]),
            ("n6", DagNodeExecMode::WorktreeWrite, vec!["astmora-app/clients/cli"]),
            ("n7", DagNodeExecMode::WorktreeWrite, vec!["examples"]),
            ("qa", DagNodeExecMode::QaVerify, vec![]),
        ];
        for (nid, mode, scope) in metas {
            store
                .set_dag_node_plan_meta(
                    &dag.id,
                    nid,
                    &DagNodePlanMeta {
                        exec_mode: mode,
                        write_scope: scope.into_iter().map(str::to_owned).collect(),
                        ..Default::default()
                    },
                )
                .expect("meta");
        }

        let refreshed = store.get_dag(&dag.id).expect("get").expect("some");
        let sel = select_dispatchable_wave_nodes(&refreshed, 5);
        let picked: Vec<&str> = sel.selected.iter().map(|n| n.id.as_str()).collect();
        // 5 disjoint nodes picked (n1, n3, n4, n5, n6); n2 conflicts with n1; n7 waits on cap=5; qa is Pending.
        assert_eq!(picked, vec!["n1", "n3", "n4", "n5", "n6"]);
        assert_eq!(sel.skipped_conflict, vec!["n2"]);
        assert_eq!(sel.skipped_capacity, vec!["n7"]);
    }

    #[test]
    fn read_only_scouts_never_conflict_even_with_empty_scope() {
        assert!(!nodes_conflict(
            DagNodeExecMode::ReadOnly,
            &[],
            DagNodeExecMode::ReadOnly,
            &[]
        ));
        assert!(!nodes_conflict(
            DagNodeExecMode::ReadOnly,
            &[],
            DagNodeExecMode::WorktreeWrite,
            &["src/a".to_owned()]
        ));
        // Empty-scope writes conservatively serialize.
        assert!(nodes_conflict(
            DagNodeExecMode::WorktreeWrite,
            &[],
            DagNodeExecMode::WorktreeWrite,
            &["src/a".to_owned()]
        ));
    }
}
