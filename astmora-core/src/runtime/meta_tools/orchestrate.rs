use std::collections::HashSet;

use chrono::Utc;
use serde_json::{json, Value};
use tokio::sync::{mpsc, watch};
use uuid::Uuid;

use crate::{
    domain::{
        AgentConfig, DagNodeStatus, DomainError, HotSession, RunEventRow, SessionEngine,
        SessionKind, SessionStatus, HUB_AGENT_ID, MAIN_SESSION_ID,
    },
    llm::MessageRole,
};

use super::str_arg;
use crate::runtime::{
    board_ops::compact_one_line,
    engine::{CollabTrace, Runtime, MAX_COLLAB_HOPS},
    events::RuntimeEvent,
    fork::PendingForkCallback,
    tools::ToolExecutionOutput,
};

/// #93 同卡同缺陷活跃委派去重闸——同卡活跃委派冲突记录（拒绝派发的证据体）。
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ActiveDelegationConflict {
    /// 在途委派的 `del_*` 标识（与新派发请求同 task_id）。
    pub task_id: String,
    /// 在途委派的目标专家。
    pub target_agent_id: String,
    /// 在途委派的发起时间（`hub_delegated` 事件 created_at）。
    pub delegated_at: String,
}

/// #93 纯函数核心：判断「同卡同缺陷」委派是否已有活跃（未闭环）在途委派。
/// 输入为近 24h run_events 三类事件行（最新在前），对账口径与 #87① 恢复器
/// `classify_lost_delegations` 完全一致：
/// - `hub_delegated` 记委派发起（payload.task_id）；
/// - `fork_callback_delivered`（payload.fork_session_ids 数组含 task_id）与
///   `collab_reply`（payload.task_id）记完成闭环；
/// - `delegation_aborted_on_restart`（payload.task_id）记已被重启恢复器标记接管。
/// 命中即在途活跃 → 返回冲突体（调用方拒绝或要求显式 force）。
pub(crate) fn find_active_delegation_conflict(
    task_id: &str,
    events: &[RunEventRow],
) -> Option<ActiveDelegationConflict> {
    let needle = task_id.trim();
    if needle.is_empty() {
        return None;
    }
    // 行序为最新在前：命中第一个与 needle 相关的事件即确定最新状态。
    for ev in events {
        match ev.kind.as_str() {
            "hub_delegated" => {
                if ev.payload.get("task_id").and_then(Value::as_str) == Some(needle) {
                    return Some(ActiveDelegationConflict {
                        task_id: needle.to_owned(),
                        target_agent_id: ev
                            .payload
                            .get("target_agent_id")
                            .and_then(Value::as_str)
                            .unwrap_or("(unknown)")
                            .to_owned(),
                        delegated_at: ev.created_at.to_rfc3339(),
                    });
                }
            }
            "fork_callback_delivered" => {
                if let Some(ids) = ev.payload.get("fork_session_ids").and_then(Value::as_array) {
                    if ids.iter().any(|id| id.as_str() == Some(needle)) {
                        return None;
                    }
                }
            }
            "collab_reply" | "delegation_aborted_on_restart" => {
                if ev.payload.get("task_id").and_then(Value::as_str) == Some(needle) {
                    return None;
                }
            }
            _ => {}
        }
    }
    None
}

impl Runtime {
    /// Host `ToolProvider` bridge (used by Hub's unified `dispatch_work` tool) that invokes the
    /// exact same `exec_hub_orchestrate` pipeline (specialist delegation, #93 dedupe ledger,
    /// hop guards, callbacks, and temporary direct links).
    pub async fn run_hub_orchestrate_from_provider(
        &self,
        ctx: &crate::runtime::extensions::ToolContext,
        args: &Value,
    ) -> ToolExecutionOutput {
        let caller_session = match self.sessions.get(&ctx.agent.id, &ctx.session_id).await {
            Ok(s) => s,
            Err(_) => match self.sessions.load_or_create_main(&ctx.agent.id).await {
                Ok(s) => s,
                Err(e) => return ToolExecutionOutput::err(format!("load caller session: {e}")),
            },
        };
        let (_cancel_tx, mut cancel_rx) = watch::channel(false);
        let collab_trace = CollabTrace::default();
        self.exec_hub_orchestrate(
            &ctx.agent,
            &caller_session,
            args,
            None,
            &mut cancel_rx,
            &collab_trace,
        )
        .await
    }

    /// Meta-Tool 4: `hub_orchestrate`
    /// Star-routing delegation to derived specialist agents (sync or detached async with callback)
    /// plus task-scoped temporary direct collaboration links between derived agents.
    pub(in crate::runtime) async fn exec_hub_orchestrate(
        &self,
        hub: &AgentConfig,
        caller_session: &HotSession,
        args: &Value,
        events: Option<&mpsc::UnboundedSender<RuntimeEvent>>,
        cancel_rx: &mut watch::Receiver<bool>,
        collab_trace: &CollabTrace,
    ) -> ToolExecutionOutput {
        let action = args
            .get("action")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase();

        match action.as_str() {
            "delegate" => {
                let Some(target_id) =
                    str_arg(args, "target_agent_id").or_else(|| str_arg(args, "agent_id"))
                else {
                    return ToolExecutionOutput::err("missing required parameter: target_agent_id");
                };
                if target_id == HUB_AGENT_ID {
                    return ToolExecutionOutput::err(
                        "cannot delegate to intelligence-hub itself; use `session_open` for self-forking",
                    );
                }
                let target_agent = match self.agents.get(target_id) {
                    Ok(a) => a,
                    Err(e) => return ToolExecutionOutput::err(e.to_string()),
                };
                let Some(task_text) = str_arg(args, "task").or_else(|| str_arg(args, "message"))
                else {
                    return ToolExecutionOutput::err("missing required parameter: task");
                };
                let split_planes = self.runtime_policy().split_front_back_planes;
                let default_session_mode = if split_planes {
                    "back_brain"
                } else {
                    "main"
                };
                let raw_session_mode = str_arg(args, "session_mode")
                    .unwrap_or(default_session_mode)
                    .to_ascii_lowercase();
                let session_mode = match raw_session_mode.as_str() {
                    "main" => "main".to_owned(),
                    "isolated" => "isolated".to_owned(),
                    "back_brain" | "back" | "brain-ops" => "back_brain".to_owned(),
                    other => {
                        return ToolExecutionOutput::err(format!(
                            "invalid session_mode '{other}' (expected 'main', 'back_brain', or 'isolated')"
                        ));
                    }
                };
                let default_bg = split_planes
                    && caller_session.kind == SessionKind::Main
                    && caller_session.id == MAIN_SESSION_ID;
                let background = args
                    .get("background")
                    .and_then(Value::as_bool)
                    .unwrap_or(default_bg);
                let inherit_context = args
                    .get("inherit_context")
                    .and_then(Value::as_bool)
                    .unwrap_or(caller_session.id == MAIN_SESSION_ID);
                let task_id = str_arg(args, "task_id")
                    .map(ToOwned::to_owned)
                    .unwrap_or_else(|| {
                        format!("del_{}", &Uuid::new_v4().simple().to_string()[..10])
                    });
                let capability = str_arg(args, "capability").map(ToOwned::to_owned);
                let model_override = str_arg(args, "model").map(ToOwned::to_owned);
                let dag_id = str_arg(args, "dag_id").map(ToOwned::to_owned);
                let dag_node_id = str_arg(args, "dag_node_id").map(ToOwned::to_owned);
                let callback_session_id = crate::runtime::fork::resolve_async_callback_session(
                    &hub.id,
                    &caller_session.id,
                    str_arg(args, "callback_session"),
                );

                if collab_trace.hops >= MAX_COLLAB_HOPS {
                    return ToolExecutionOutput::err(format!(
                        "cross-agent hop limit reached ({} >= max {} hops; chain: {} -> {}); conclude and return your result directly instead of delegating further",
                        collab_trace.hops,
                        MAX_COLLAB_HOPS,
                        collab_trace.chain_display(),
                        hub.id
                    ));
                }
                if !background && collab_trace.contains(&target_agent.id) {
                    return ToolExecutionOutput::err(format!(
                        "sync cycle detected: '{}' is already waiting in the current collaboration chain ({} -> {}); reply directly to it instead of synchronously delegating back, or set `background: true` for an async follow-up",
                        target_agent.id,
                        collab_trace.chain_display(),
                        hub.id
                    ));
                }
                let next_trace = collab_trace.next_hop(&hub.id);

                // #93 同卡同缺陷活跃委派去重闸：delegate 前查近 24h 委派账本（run_events
                // `hub_delegated` / 闭环 / 重启接管四类事件），同 task_id 已有活跃在途委派时
                // 拒绝派发（防 #87 缺陷②式孪生 worker 并发双写同一文件域），除非显式
                // `force: true`。仅对调用方显式传入的 task_id 生效（自动生成的 UUID 不可能
                // 与在途账本撞车）。闸门读账本失败时 fail-open 放行（宁漏不重误拒）。
                let force = args
                    .get("force")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let explicit_task_id = str_arg(args, "task_id").is_some();
                if !force && explicit_task_id {
                    let since = (Utc::now() - chrono::Duration::hours(24)).to_rfc3339();
                    let ledger: Vec<RunEventRow> = self
                        .archive
                        .list_events_by_kind_prefix("hub_delegated", &since, 200)
                        .unwrap_or_default();
                    let closures: Vec<RunEventRow> = self
                        .archive
                        .list_events_by_kind_prefix("fork_callback", &since, 500)
                        .unwrap_or_default();
                    let mut scan: Vec<RunEventRow> = ledger;
                    scan.extend(closures);
                    scan.extend(
                        self.archive
                            .list_events_by_kind_prefix("collab_reply", &since, 500)
                            .unwrap_or_default(),
                    );
                    scan.extend(
                        self.archive
                            .list_events_by_kind_prefix("delegation_aborted", &since, 200)
                            .unwrap_or_default(),
                    );
                    scan.sort_by(|a, b| b.created_at.cmp(&a.created_at));
                    if let Some(conflict) = find_active_delegation_conflict(&task_id, &scan) {
                        // 留痕拒绝（账本事件），便于事后审计孪生派发企图。
                        let _ = self.archive.record_event(
                            &hub.id,
                            &caller_session.id,
                            "delegation_dedupe_rejected",
                            &json!({
                                "task_id": conflict.task_id,
                                "in_flight_target_agent_id": conflict.target_agent_id,
                                "delegated_at": conflict.delegated_at,
                                "attempted_target_agent_id": target_agent.id,
                                "force": false,
                            }),
                        );
                        return ToolExecutionOutput::err(format!(
                            "active delegation already running for task_id '{}' (target agent '{}', delegated at {}); \
                             re-dispatching now would spawn a twin worker double-writing the same file domain. \
                             Wait for its callback, or pass force: true to explicitly take over (relay/merge semantics)",
                            conflict.task_id, conflict.target_agent_id, conflict.delegated_at
                        ));
                    }
                }

                let context_prefix = if inherit_context {
                    let mut ctx_parts: Vec<String> = Vec::new();
                    if let Some(summary) = caller_session
                        .summary
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    {
                        ctx_parts.push(format!(
                            "parent_summary: {}",
                            compact_one_line(summary, 1200)
                        ));
                    }
                    let recent: Vec<String> = caller_session
                        .entries
                        .iter()
                        .filter(|e| {
                            matches!(e.role, MessageRole::User | MessageRole::Assistant)
                                && !e.content.trim().is_empty()
                        })
                        .rev()
                        .take(4)
                        .collect::<Vec<_>>()
                        .into_iter()
                        .rev()
                        .map(|e| {
                            let role = if e.role == MessageRole::User {
                                "user"
                            } else {
                                "assistant"
                            };
                            format!("- [{role}] {}", compact_one_line(&e.content, 300))
                        })
                        .collect();
                    if !recent.is_empty() {
                        ctx_parts.push(format!("recent_exchanges:\n{}", recent.join("\n")));
                    }
                    let scope_parent =
                        Self::resolve_shared_scope_parent(hub, caller_session);
                    let mut fact_lines: Vec<String> = Vec::new();
                    let mut seen_keys: HashSet<String> = HashSet::new();
                    for scope in [
                        Self::shared_memory_scope(&hub.id, &scope_parent, Some(&task_id)),
                        Self::shared_memory_scope(&hub.id, &scope_parent, None),
                    ] {
                        if let Ok(facts) = self.shared_memory.list_facts(&scope, 15) {
                            for f in facts {
                                if seen_keys.insert(f.fact_key.clone()) {
                                    fact_lines.push(format!(
                                        "- `{}`: {}",
                                        f.fact_key,
                                        compact_one_line(&f.value, 240)
                                    ));
                                }
                            }
                        }
                    }
                    if !fact_lines.is_empty() {
                        ctx_parts.push(format!("shared_facts:\n{}", fact_lines.join("\n")));
                    }
                    if ctx_parts.is_empty() {
                        String::new()
                    } else {
                        format!("<hub_context>\n{}\n</hub_context>\n\n", ctx_parts.join("\n\n"))
                    }
                } else {
                    String::new()
                };

                let delegated_prompt = format!(
                    "{context_prefix}[Delegated by {} · task_id={}]\n{}",
                    hub.id, task_id, task_text
                );

                let _ = self.archive.record_event(
                    &hub.id,
                    &caller_session.id,
                    "hub_delegated",
                    &json!({
                        "task_id": task_id,
                        "target_agent_id": target_agent.id,
                        "session_mode": session_mode,
                        "background": background,
                        "task": task_text,
                    }),
                );
                self.publish_event(
                    &hub.id,
                    &events.cloned(),
                    RuntimeEvent::HubDelegated {
                        task_id: task_id.clone(),
                        target_agent_id: target_agent.id.clone(),
                        session_mode: session_mode.clone(),
                        background,
                        task: task_text.to_owned(),
                    },
                );

                // Bind linked DAG node to the specialist execution window if specified.
                if let (Some(did), Some(nid)) = (dag_id.as_deref(), dag_node_id.as_deref()) {
                    let initial_window = match session_mode.as_str() {
                        "main" => MAIN_SESSION_ID,
                        "back_brain" => crate::domain::BRAIN_OPS_SESSION_ID,
                        _ => "isolated",
                    };
                    let _ = self.start_dag_node(did, nid, &target_agent.id, initial_window, events);
                }

                if background {
                    let runtime = self.clone();
                    let hub_id = hub.id.clone();
                    let target_id_owned = target_agent.id.clone();
                    let task_id_owned = task_id.clone();
                    let task_summary_goal = task_text.to_owned();
                    let mode_owned = session_mode.clone();
                    let capability_owned = capability.clone();
                    let dag_id_owned = dag_id.clone();
                    let dag_node_id_owned = dag_node_id.clone();
                    let callback_sid_owned = callback_session_id.clone();

                    let bg_guard = self.begin_background_job();
                    tokio::spawn(async move {
                        let _bg_guard = bg_guard;
                        let res = runtime
                            .run_delegated_turn(
                                target_agent,
                                &mode_owned,
                                &delegated_prompt,
                                capability_owned.as_deref(),
                                model_override.as_deref(),
                                None,
                                next_trace,
                                dag_id_owned.as_deref(),
                                dag_node_id_owned.as_deref(),
                            )
                            .await;
                        let (ok, deliverable) = match res {
                            Ok((sid, content)) => (true, (sid, content)),
                            Err(err) => (false, (mode_owned.clone(), err.to_string())),
                        };
                        if let (Some(did), Some(nid)) =
                            (dag_id_owned.as_deref(), dag_node_id_owned.as_deref())
                        {
                            let _ = runtime.finish_dag_node(
                                did,
                                nid,
                                if ok {
                                    DagNodeStatus::Completed
                                } else {
                                    DagNodeStatus::Failed
                                },
                                Some(&compact_one_line(&deliverable.1, 240)),
                                None,
                            );
                        }
                        runtime.publish_event(
                            &hub_id,
                            &None,
                            RuntimeEvent::HubDelegationFinished {
                                task_id: task_id_owned.clone(),
                                target_agent_id: target_id_owned.clone(),
                                session_id: deliverable.0.clone(),
                                ok,
                                deliverable: deliverable.1.clone(),
                            },
                        );
                        // Route completion through the shared coalescing callback queue so multiple
                        // specialists finishing concurrently merge cleanly into the target mind brain
                        // (or explicitly requested session) without flooding `main`.
                        runtime.enqueue_parent_callback(
                            &hub_id,
                            &callback_sid_owned,
                            PendingForkCallback {
                                session_id: task_id_owned,
                                engine: mode_owned,
                                capability: capability_owned,
                                from_agent_id: Some(target_id_owned),
                                goal: task_summary_goal,
                                ok,
                                summary: deliverable.1,
                                finished_at: Utc::now(),
                            },
                        );
                    });

                    return ToolExecutionOutput::ok_json(json!({
                        "ok": true,
                        "status": "running",
                        "task_id": task_id,
                        "target_agent_id": target_id,
                        "session_mode": session_mode,
                        "callback_session": callback_session_id,
                        "dag_id": dag_id,
                        "dag_node_id": dag_node_id,
                        "background": true,
                        "message": format!("Delegated asynchronously; the specialist's deliverable will flow back to session `{callback_session_id}` automatically upon completion (keeping `main` clean for human conversation)."),
                    }));
                }

                match self
                    .run_delegated_turn(
                        target_agent,
                        &session_mode,
                        &delegated_prompt,
                        capability.as_deref(),
                        model_override.as_deref(),
                        Some(cancel_rx),
                        next_trace,
                        dag_id.as_deref(),
                        dag_node_id.as_deref(),
                    )
                    .await
                {
                    Ok((session_id, deliverable)) => {
                        if let (Some(did), Some(nid)) = (dag_id.as_deref(), dag_node_id.as_deref())
                        {
                            let _ = self.finish_dag_node(
                                did,
                                nid,
                                DagNodeStatus::Completed,
                                Some(&compact_one_line(&deliverable, 240)),
                                events,
                            );
                        }
                        // #93 闸门闭环口径：同步委派即时交付，不走 fork 回调队列，须显式落
                        // `fork_callback_delivered`（fork_session_ids 含 task_id，与 fork.rs
                        // 回调管线同构）——否则同卡重派会被去重闸误判为活跃在途。
                        let _ = self.archive.record_event(
                            &hub.id,
                            &caller_session.id,
                            "fork_callback_delivered",
                            &json!({
                                "fork_session_ids": [task_id.clone()],
                                "triggered_turn": false,
                                "sync_delegation": true,
                            }),
                        );
                        self.publish_event(
                            &hub.id,
                            &events.cloned(),
                            RuntimeEvent::HubDelegationFinished {
                                task_id: task_id.clone(),
                                target_agent_id: target_id.to_owned(),
                                session_id: session_id.clone(),
                                ok: true,
                                deliverable: deliverable.clone(),
                            },
                        );
                        ToolExecutionOutput::ok_json(json!({
                            "ok": true,
                            "task_id": task_id,
                            "target_agent_id": target_id,
                            "session_id": session_id,
                            "dag_id": dag_id,
                            "dag_node_id": dag_node_id,
                            "background": false,
                            "deliverable": deliverable,
                        }))
                    }
                    Err(e) => {
                        if let (Some(did), Some(nid)) = (dag_id.as_deref(), dag_node_id.as_deref())
                        {
                            let _ = self.finish_dag_node(
                                did,
                                nid,
                                DagNodeStatus::Failed,
                                Some(&compact_one_line(&e.to_string(), 240)),
                                events,
                            );
                        }
                        // #93 闸门闭环口径：同步委派失败同样闭环，允许同卡重派（失败≠在途）。
                        let _ = self.archive.record_event(
                            &hub.id,
                            &caller_session.id,
                            "fork_callback_delivered",
                            &json!({
                                "fork_session_ids": [task_id.clone()],
                                "triggered_turn": false,
                                "sync_delegation": true,
                                "ok": false,
                            }),
                        );
                        self.publish_event(
                            &hub.id,
                            &events.cloned(),
                            RuntimeEvent::HubDelegationFinished {
                                task_id: task_id.clone(),
                                target_agent_id: target_id.to_owned(),
                                session_id: session_mode,
                                ok: false,
                                deliverable: e.to_string(),
                            },
                        );
                        ToolExecutionOutput::err(format!("delegation to {target_id} failed: {e}"))
                    }
                }
            }
            "open_direct_link" => {
                let Some(agent_a) = str_arg(args, "agent_a") else {
                    return ToolExecutionOutput::err("missing required parameter: agent_a");
                };
                let Some(agent_b) = str_arg(args, "agent_b") else {
                    return ToolExecutionOutput::err("missing required parameter: agent_b");
                };
                if let Err(e) = self.agents.get(agent_a) {
                    return ToolExecutionOutput::err(e.to_string());
                }
                if let Err(e) = self.agents.get(agent_b) {
                    return ToolExecutionOutput::err(e.to_string());
                }
                let task_id = str_arg(args, "task_id")
                    .map(ToOwned::to_owned)
                    .unwrap_or_else(|| {
                        format!("task_{}", &Uuid::new_v4().simple().to_string()[..10])
                    });
                let reason = str_arg(args, "reason").unwrap_or("");
                let ttl_minutes = args.get("ttl_minutes").and_then(Value::as_u64);

                match self
                    .collab
                    .open_link(agent_a, agent_b, &task_id, reason, ttl_minutes, &hub.id)
                {
                    Ok((link, created)) => {
                        let _ = self.archive.record_event(
                            &hub.id,
                            MAIN_SESSION_ID,
                            "direct_link_opened",
                            &json!({
                                "link_id": link.id,
                                "task_id": link.task_id,
                                "agent_a": link.agent_a,
                                "agent_b": link.agent_b,
                                "created": created,
                            }),
                        );
                        self.publish_event(
                            &hub.id,
                            &events.cloned(),
                            RuntimeEvent::DirectLinkChanged {
                                action: "opened".into(),
                                link_id: link.id.clone(),
                                task_id: link.task_id.clone(),
                                agent_a: link.agent_a.clone(),
                                agent_b: link.agent_b.clone(),
                            },
                        );
                        ToolExecutionOutput::ok_json(json!({
                            "ok": true,
                            "created": created,
                            "link": link,
                        }))
                    }
                    Err(e) => ToolExecutionOutput::err(e.to_string()),
                }
            }
            "close_direct_link" => {
                let link_id = str_arg(args, "link_id").or_else(|| str_arg(args, "id"));
                let task_id = str_arg(args, "task_id");
                match self.collab.close_link(link_id, task_id) {
                    Ok(closed) => {
                        for link in &closed {
                            let _ = self.archive.record_event(
                                &hub.id,
                                MAIN_SESSION_ID,
                                "direct_link_closed",
                                &json!({
                                    "link_id": link.id,
                                    "task_id": link.task_id,
                                }),
                            );
                            self.publish_event(
                                &hub.id,
                                &events.cloned(),
                                RuntimeEvent::DirectLinkChanged {
                                    action: "closed".into(),
                                    link_id: link.id.clone(),
                                    task_id: link.task_id.clone(),
                                    agent_a: link.agent_a.clone(),
                                    agent_b: link.agent_b.clone(),
                                },
                            );
                        }
                        ToolExecutionOutput::ok_json(json!({
                            "ok": true,
                            "closed_count": closed.len(),
                            "links": closed,
                        }))
                    }
                    Err(e) => ToolExecutionOutput::err(e.to_string()),
                }
            }
            "list_direct_links" => {
                let agent_filter = str_arg(args, "agent_id");
                let task_filter = str_arg(args, "task_id");
                let include_closed = args
                    .get("include_closed")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                match self
                    .collab
                    .list_links(agent_filter, task_filter, include_closed, 100)
                {
                    Ok(links) => ToolExecutionOutput::ok_json(json!({
                        "ok": true,
                        "links": links,
                    })),
                    Err(e) => ToolExecutionOutput::err(e.to_string()),
                }
            }
            other => ToolExecutionOutput::err(format!(
                "invalid hub_orchestrate action '{other}' (expected delegate|open_direct_link|close_direct_link|list_direct_links)"
            )),
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(in crate::runtime) async fn run_delegated_turn(
        &self,
        target_agent: AgentConfig,
        session_mode: &str,
        prompt: &str,
        capability: Option<&str>,
        model_override: Option<&str>,
        caller_cancel: Option<&mut watch::Receiver<bool>>,
        collab_trace: CollabTrace,
        dag_id: Option<&str>,
        dag_node_id: Option<&str>,
    ) -> Result<(String, String), DomainError> {
        if session_mode == "isolated" {
            let sid = format!("bg-{}", &Uuid::new_v4().simple().to_string()[..8]);
            let now = Utc::now();
            let bg_session = HotSession {
                id: sid.clone(),
                agent_id: target_agent.id.clone(),
                kind: SessionKind::Background,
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
                parent_session_id: Some(MAIN_SESSION_ID.to_owned()),
                goal: Some(prompt.chars().take(240).collect()),
                cwd: None,
                capability: capability.map(ToOwned::to_owned),
                background: true,
                keep_open: false,
                status: SessionStatus::Active,
                summary: None,
                watermark_seq: 0,
                activated_tool_groups: Vec::new(),
                entries: Vec::new(),
                created_at: now,
                updated_at: now,
            };
            self.sessions.create(&bg_session).await?;
            if let (Some(did), Some(nid)) = (dag_id, dag_node_id) {
                let _ = self.start_dag_node(did, nid, &target_agent.id, &sid, None);
            }
            let (turn_id, mut target_cancel_rx) = self.register_cancel(&target_agent.id, &sid);
            let bridge = self.spawn_cancel_bridge(&target_agent.id, &sid, caller_cancel);
            let res = self
                .run_session_loop(
                    &target_agent,
                    bg_session,
                    prompt,
                    Vec::new(),
                    model_override,
                    None,
                    &mut target_cancel_rx,
                    0,
                    collab_trace,
                )
                .await;
            if let Some(handle) = bridge {
                handle.abort();
            }
            self.clear_cancel(&target_agent.id, &sid, turn_id);
            let _ = self.sessions.close_and_remove(&target_agent.id, &sid).await;
            self.cleanup_closed_session_state(&target_agent.id, &sid);
            let outcome = res?;
            return Ok((sid, outcome.content));
        }

        // Persistent target session delegation (`main` or direct-to-`back_brain`): acquires the
        // target window's turn lock cooperatively AND registers a preemptible cancel handle so
        // `/stop`, user chat preemption, caller cancellation, or graceful shutdown can interrupt cleanly.
        let target_session_id = if session_mode == "back_brain" {
            crate::domain::BRAIN_OPS_SESSION_ID
        } else {
            MAIN_SESSION_ID
        };
        let turn_lock = self.session_turn_lock(&target_agent.id, target_session_id);
        let (_turn_guard, turn_id, mut target_cancel_rx) = loop {
            if caller_cancel.as_ref().is_some_and(|rx| *rx.borrow()) {
                return Err(DomainError::Storage("delegation cancelled".into()));
            }
            let guard = turn_lock.lock().await;
            if let Some((tid, rx)) =
                self.try_register_callback_cancel(&target_agent.id, target_session_id)
            {
                break (guard, tid, rx);
            }
            // A user turn is actively queued on target session: yield so user gets priority.
            drop(guard);
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        };

        let bridge =
            self.spawn_cancel_bridge(&target_agent.id, target_session_id, caller_cancel);
        let session_res = if target_session_id == MAIN_SESSION_ID {
            self.sessions.load_or_create_main(&target_agent.id).await
        } else {
            let mut s = self
                .sessions
                .load_or_create_hub_mind(&target_agent.id, target_session_id)
                .await?;
            // Preserve Brain/Hands split `acp_device` configured on `main` when delegating into
            // `back_brain` for a remote-bound agent.
            if s.acp_device.is_none() {
                if let Ok(main_s) = self.sessions.get(&target_agent.id, MAIN_SESSION_ID).await {
                    if main_s.acp_device.is_some() {
                        s.acp_device = main_s.acp_device;
                        if s.acp_mode.is_none() {
                            s.acp_mode = main_s.acp_mode;
                        }
                        if s.acp_model.is_none() {
                            s.acp_model = main_s.acp_model;
                        }
                    }
                }
            }
            Ok(s)
        };
        let outcome = match session_res {
            Ok(session) => {
                let (effective_engine, effective_model_override) = self
                    .resolve_effective_turn_engine(&target_agent, &session, model_override)
                    .await;
                match effective_engine {
                    crate::domain::SessionEngine::Acp { agent_id: acp_id } => {
                        Box::pin(self.run_acp_session_turn(
                            &target_agent,
                            session,
                            &acp_id,
                            prompt,
                            Vec::new(),
                            None,
                            effective_model_override,
                            None,
                            &mut target_cancel_rx,
                        ))
                        .await
                    }
                    crate::domain::SessionEngine::Api => {
                        self.run_session_loop(
                            &target_agent,
                            session,
                            prompt,
                            Vec::new(),
                            effective_model_override,
                            None,
                            &mut target_cancel_rx,
                            0,
                            collab_trace,
                        )
                        .await
                    }
                }
            }
            Err(err) => Err(err),
        };
        if let Some(handle) = bridge {
            handle.abort();
        }
        self.clear_cancel(&target_agent.id, target_session_id, turn_id);
        drop(_turn_guard);

        let outcome = outcome?;
        if target_session_id == MAIN_SESSION_ID {
            let _ = self
                .maybe_trigger_host_compact(&target_agent.id, MAIN_SESSION_ID, None)
                .await;
        } else {
            let _ = self
                .sessions
                .trim_entries_on_user_boundary(&target_agent.id, target_session_id, 24)
                .await;
        }
        Ok((target_session_id.to_owned(), outcome.content))
    }

    fn spawn_cancel_bridge(
        &self,
        target_agent_id: &str,
        target_session_id: &str,
        caller_cancel: Option<&mut watch::Receiver<bool>>,
    ) -> Option<tokio::task::JoinHandle<()>> {
        let mut caller_rx = caller_cancel?.clone();
        if *caller_rx.borrow() {
            let _ = self.stop(target_agent_id, target_session_id);
            return None;
        }
        let runtime = self.clone();
        let aid = target_agent_id.to_owned();
        let sid = target_session_id.to_owned();
        Some(tokio::spawn(async move {
            while caller_rx.changed().await.is_ok() {
                if *caller_rx.borrow() {
                    let _ = runtime.stop(&aid, &sid);
                    break;
                }
            }
        }))
    }
}

#[cfg(test)]
mod dedupe_gate_tests {
    use super::*;
    use crate::domain::RunEventRow;

    fn row(kind: &str, payload: Value, minutes_ago: i64) -> RunEventRow {
        RunEventRow {
            id: 0,
            agent_id: "intelligence-hub".into(),
            session_id: "main".into(),
            kind: kind.into(),
            payload,
            created_at: Utc::now() - chrono::Duration::minutes(minutes_ago),
        }
    }

    #[test]
    fn active_delegation_conflict_detected_for_same_task_id() {
        let events = vec![row(
            "hub_delegated",
            json!({
                "task_id": "task-93",
                "target_agent_id": "proj-astmora",
                "session_mode": "isolated",
                "background": true,
                "task": "same card same defect"
            }),
            30,
        )];
        let conflict = find_active_delegation_conflict("task-93", &events)
            .expect("in-flight delegation for the same task_id must conflict");
        assert_eq!(conflict.task_id, "task-93");
        assert_eq!(conflict.target_agent_id, "proj-astmora");
        assert!(
            find_active_delegation_conflict("task-other", &events).is_none(),
            "different task_id must never conflict"
        );
    }

    #[test]
    fn completed_delegation_allows_re_dispatch() {
        // 最新在前：fork 回调闭环（较新）覆盖发起记录（较旧）→ 允许重派。
        let events = vec![
            row(
                "fork_callback_delivered",
                json!({ "fork_session_ids": ["task-93"] }),
                5,
            ),
            row(
                "hub_delegated",
                json!({ "task_id": "task-93", "target_agent_id": "proj-astmora" }),
                30,
            ),
        ];
        assert!(find_active_delegation_conflict("task-93", &events).is_none());

        // collab_reply 闭环口径。
        let events = vec![
            row("collab_reply", json!({ "task_id": "task-93" }), 4),
            row("hub_delegated", json!({ "task_id": "task-93" }), 30),
        ];
        assert!(find_active_delegation_conflict("task-93", &events).is_none());

        // #87① 重启恢复器已接管（aborted_on_restart 标记）→ 视为已闭环，允许显式重派。
        let events = vec![
            row("delegation_aborted_on_restart", json!({ "task_id": "task-93" }), 3),
            row("hub_delegated", json!({ "task_id": "task-93" }), 30),
        ];
        assert!(find_active_delegation_conflict("task-93", &events).is_none());
    }

    #[test]
    fn empty_task_id_never_conflicts() {
        let events = vec![row("hub_delegated", json!({ "task_id": "" }), 10)];
        assert!(find_active_delegation_conflict("", &events).is_none());
        assert!(find_active_delegation_conflict("   ", &events).is_none());
    }

    #[test]
    fn newer_delegation_after_older_closure_still_conflicts() {
        // Newest-first order: a newer in-flight delegation followed by an older closure of the same task_id.
        let events = vec![
            row(
                "hub_delegated",
                json!({ "task_id": "task-93", "target_agent_id": "proj-astmora" }),
                2,
            ),
            row("collab_reply", json!({ "task_id": "task-93" }), 30),
        ];
        let conflict = find_active_delegation_conflict("task-93", &events)
            .expect("newer active delegation after older closure must still conflict");
        assert_eq!(conflict.target_agent_id, "proj-astmora");
    }
}
