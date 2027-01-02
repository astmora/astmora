use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use serde_json::{json, Value};

use super::directives::{CreateDirectiveInput, DirectiveStatus};
use super::feedback::{FeedbackSubmitOutcome, SubmitFeedbackInput};
use super::sensor::is_system_introspection_session;
use astmora_core::{
    domain::{
        is_protected_system_agent_id, parse_run_at, AgentConfig, CreateScheduleRequest, DelayUnit,
        FrictionEventRow, HotSession, HubBrainRole, ScheduleDelay, ScheduleTarget, SessionKind,
        TriggerMode, BRAIN_OPS_SESSION_ID, HUB_AGENT_ID, MAIN_SESSION_ID,
    },
    llm::ToolDefinition,
    runtime::{
        ApprovalDecision, HubToolScope, ToolActivationPolicy, ToolContext, ToolExecutionOutput,
        ToolProvider, ToolSafetyClass,
    },
};

use crate::{
    bus::{AttentionLevel, NewNotice, ServiceNoticeLevel},
    plugins::protocol::UpdatePluginConfigRequest,
};

use super::{
    gatekeeper::HubControlService,
    mind,
    store::{approval_red_line_reason, HubDecisionKind, HubDecisionRecord, HubDecisionStatus},
};

pub const HUB_CONTROL_TOOL_PROVIDER_ID: &str = "hub_control";

pub(super) fn hub_control_tool_scope(name: &str) -> Option<HubToolScope> {
    match name {
        "dispatch_work" | "hub_briefing" | "decision_resolve" => {
            Some(HubToolScope::MAIN_DECISION | HubToolScope::OPS_BRAIN)
        }
        "directive_report"
        | "hub_decide_choice"
        | "hub_decide_approval"
        | "hub_escalate_to_user" => Some(HubToolScope::OPS_BRAIN | HubToolScope::GATEKEEPER),
        "hub_strategic_mind" | "hub_manage_autonomy" => Some(HubToolScope::OPS_BRAIN),
        "hub_manage_experts" | "hub_manage_plugins" => Some(HubToolScope::FORK_FORGE),
        "hub_manage_schedules" => Some(HubToolScope::FORK_ACTION),
        "report_feedback" => Some(
            HubToolScope::OPS_BRAIN
                | HubToolScope::FORK_RESEARCH
                | HubToolScope::FORK_FORGE
                | HubToolScope::FORK_ACTION,
        ),
        // `hub_overview` is only exposed on unconfined (Standalone) hub sessions.
        "hub_overview" => Some(HubToolScope::NONE),
        _ => None,
    }
}

pub(super) struct HubControlToolProvider {
    pub service: HubControlService,
}

#[async_trait]
impl ToolProvider for HubControlToolProvider {
    fn id(&self) -> &str {
        HUB_CONTROL_TOOL_PROVIDER_ID
    }

    fn tools_for_session(&self, agent: &AgentConfig, kind: SessionKind) -> Vec<ToolDefinition> {
        self.tools_for_session_with_id(agent, kind, "")
    }

    fn tools_for_session_with_id(
        &self,
        agent: &AgentConfig,
        kind: SessionKind,
        session_id: &str,
    ) -> Vec<ToolDefinition> {
        if matches!(kind, SessionKind::Review | SessionKind::Compact) {
            return Vec::new();
        }
        if agent.id != HUB_AGENT_ID {
            let sid = session_id.trim();
            let mut tools = vec![def_report_feedback()];
            if kind == SessionKind::Background
                && (HubBrainRole::from_session_id(sid).is_some()
                    || astmora_core::domain::is_live_branch_session_id(sid))
            {
                tools.push(def_directive_report());
            }
            return tools;
        }
        vec![
            def_dispatch_work(),
            def_hub_briefing(),
            def_decision_resolve(),
            def_directive_report(),
            def_report_feedback(),
            def_hub_overview(),
            def_hub_manage_experts(),
            def_hub_manage_plugins(),
            def_hub_strategic_mind(),
            def_hub_manage_schedules(),
            def_hub_manage_autonomy(),
            def_hub_decide_choice(),
            def_hub_decide_approval(),
            def_hub_escalate_to_user(),
        ]
    }

    fn hub_tool_scope(&self, name: &str) -> Option<HubToolScope> {
        hub_control_tool_scope(name)
    }

    fn tool_activation_policy(
        &self,
        name: &str,
        agent: &AgentConfig,
        _session: &HotSession,
    ) -> Option<ToolActivationPolicy> {
        if !agent.is_hub && matches!(name, "report_feedback" | "directive_report") {
            return Some(ToolActivationPolicy::DeferredGroup {
                group: "orchestration",
                network_gated: false,
            });
        }
        if agent.is_hub
            && matches!(
                name,
                "hub_strategic_mind"
                    | "hub_manage_autonomy"
                    | "hub_decide_choice"
                    | "hub_decide_approval"
                    | "hub_escalate_to_user"
                    | "report_feedback"
            )
        {
            return Some(ToolActivationPolicy::DeferredGroup {
                group: "hub_admin",
                network_gated: false,
            });
        }
        None
    }

    fn classify_safety(&self, name: &str, arguments: &Value) -> ToolSafetyClass {
        if matches!(name, "hub_overview" | "hub_briefing") {
            ToolSafetyClass::ReadOnlySpeculative
        } else if name == "dispatch_work" {
            match arguments
                .get("action")
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or("run")
            {
                "status" => ToolSafetyClass::ReadOnlySpeculative,
                "run" => ToolSafetyClass::ParallelBatch,
                _ => ToolSafetyClass::ExclusiveSerial,
            }
        } else if name == "report_feedback"
            && arguments
                .get("action")
                .and_then(Value::as_str)
                .is_some_and(|a| a.trim() == "list")
        {
            ToolSafetyClass::ReadOnlySpeculative
        } else {
            ToolSafetyClass::ExclusiveSerial
        }
    }

    async fn execute(
        &self,
        ctx: &ToolContext,
        name: &str,
        arguments: &Value,
    ) -> Option<ToolExecutionOutput> {
        let handled = matches!(
            name,
            "dispatch_work"
                | "hub_briefing"
                | "decision_resolve"
                | "directive_report"
                | "report_feedback"
                | "hub_overview"
                | "hub_manage_experts"
                | "hub_manage_plugins"
                | "hub_strategic_mind"
                | "hub_manage_schedules"
                | "hub_manage_autonomy"
                | "hub_decide_choice"
                | "hub_decide_approval"
                | "hub_escalate_to_user"
        );
        if !handled {
            return None;
        }
        if matches!(ctx.session_kind, SessionKind::Review | SessionKind::Compact) {
            return Some(ToolExecutionOutput::err(
                "hub_control tools are disabled in review/compact sessions",
            ));
        }
        if ctx.agent.id != HUB_AGENT_ID
            && !matches!(name, "directive_report" | "report_feedback")
        {
            return Some(ToolExecutionOutput::err(
                "hub_control tools are restricted exclusively to intelligence-hub",
            ));
        }

        let out = match name {
            "dispatch_work" => self.exec_dispatch_work(ctx, arguments).await,
            "hub_briefing" => self.exec_briefing(arguments).await,
            "decision_resolve" => self.exec_decision_resolve(arguments),
            "directive_report" => self.exec_directive_report(ctx, arguments),
            "report_feedback" => self.exec_report_feedback(ctx, arguments).await,
            "hub_overview" => self.exec_overview(arguments).await,
            "hub_manage_experts" => self.exec_manage_experts(arguments).await,
            "hub_manage_plugins" => self.exec_manage_plugins(arguments).await,
            "hub_strategic_mind" => self.exec_strategic_mind(arguments),
            "hub_manage_schedules" => self.exec_manage_schedules(arguments),
            "hub_manage_autonomy" => self.exec_manage_autonomy(arguments).await,
            "hub_decide_choice" => self.exec_decide_choice(arguments),
            "hub_decide_approval" => self.exec_decide_approval(arguments),
            "hub_escalate_to_user" => self.exec_escalate_to_user(arguments),
            _ => unreachable!(),
        };
        Some(out)
    }
}

impl HubControlToolProvider {
    /// Unified Single-Brain v5 worker & specialist dispatcher (`dispatch_work`), replacing
    /// `session_open` + `brain_dispatch` + `hub_orchestrate` + `hub_queue` on Hub LLM surfaces.
    /// Enforces physical `ScopeLockRegistry` write locks on non-worktree scopes and auto-escalates
    /// `worktree: true` coding workers to flagship `grok-4.7` + Independent Diff Critic.
    async fn exec_dispatch_work(&self, ctx: &ToolContext, args: &Value) -> ToolExecutionOutput {
        let action = args
            .get("action")
            .and_then(Value::as_str)
            .unwrap_or("run")
            .trim()
            .to_ascii_lowercase();
        let runtime = &self.service.0.runtime;
        // Prune any detached locks whose backing fork already exited.
        self.service.scope_locks().prune_stale(|info| {
            if info.work_id.starts_with("fork-") {
                runtime
                    .get_fork(&info.work_id)
                    .is_some_and(|f| f.status == astmora_core::runtime::ForkRunStatus::Running)
            } else {
                true
            }
        });

        match action.as_str() {
            "run" => {
                let target_agent_id = req_str(args, "target_agent_id")
                    .or_else(|| req_str(args, "agent_id"))
                    .filter(|aid| *aid != HUB_AGENT_ID);
                let raw_role = req_str(args, "role")
                    .unwrap_or(if target_agent_id.is_some() {
                        "expert"
                    } else {
                        "action"
                    })
                    .to_ascii_lowercase();
                let Some(goal) = req_str(args, "goal").or_else(|| req_str(args, "task")) else {
                    return ToolExecutionOutput::err("dispatch_work(run) requires `goal`");
                };

                // Specialist expert delegation branch (`role == "expert"` or explicit `target_agent_id`).
                if raw_role == "expert" || target_agent_id.is_some() {
                    let Some(target_aid) = target_agent_id else {
                        return ToolExecutionOutput::err(
                            "dispatch_work(role=\"expert\") requires `target_agent_id`",
                        );
                    };
                    let background = args
                        .get("background")
                        .and_then(Value::as_bool)
                        .unwrap_or(true);
                    let mut orch = json!({
                        "action": "delegate",
                        "target_agent_id": target_aid,
                        "task": goal,
                        "background": background,
                    });
                    for key in [
                        "session_mode",
                        "inherit_context",
                        "task_id",
                        "capability",
                        "model",
                        "callback_session",
                        "force",
                    ] {
                        if let Some(v) = args.get(key) {
                            orch[key] = v.clone();
                        }
                    }
                    return runtime.run_hub_orchestrate_from_provider(ctx, &orch).await;
                }

                // Local Hub ephemeral worker branch (`action` | `research` | `forge` | `general`).
                let role = match raw_role.as_str() {
                    "action" | "research" | "forge" | "general" => raw_role.as_str(),
                    other => {
                        return ToolExecutionOutput::err(format!(
                            "invalid dispatch_work role `{other}` (expected action|research|forge|general|expert)"
                        ));
                    }
                };
                let worktree = args
                    .get("worktree")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let read_only = args
                    .get("read_only")
                    .and_then(Value::as_bool)
                    .unwrap_or(role == "research");
                let background = args
                    .get("background")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let force = args.get("force").and_then(Value::as_bool).unwrap_or(false);
                let needs_write_lock = !read_only && role != "research";

                let pending_work_id = format!(
                    "work-{}",
                    &uuid::Uuid::new_v4().simple().to_string()[..10]
                );
                let scope_guard = if needs_write_lock {
                    let effective_scope = if worktree {
                        format!("worktree:{pending_work_id}")
                    } else if let Some(explicit) = req_str(args, "scope_key") {
                        explicit.to_owned()
                    } else if let Some(cwd_arg) = req_str(args, "cwd") {
                        let p = Path::new(cwd_arg);
                        if p.is_absolute() {
                            cwd_arg.to_owned()
                        } else {
                            ctx.base_cwd.join(p).to_string_lossy().into_owned()
                        }
                    } else {
                        ctx.base_cwd.to_string_lossy().into_owned()
                    };
                    match self.service.scope_locks().try_acquire(
                        &effective_scope,
                        &ctx.session_id,
                        &pending_work_id,
                        force,
                    ) {
                        Ok(g) => Some(g),
                        Err(conflict) => {
                            return ToolExecutionOutput::err(conflict.to_string());
                        }
                    }
                } else {
                    None
                };

                // Build arguments for the kernel `exec_session_open` engine (Context Fork +
                // isolated Git worktree + kernel `verified_evidence` + Independent Diff Critic).
                let mut fork_args = json!({
                    "goal": goal,
                    "role": role,
                    "background": background,
                    "worktree": worktree,
                    "read_only": read_only,
                });
                for key in [
                    "cwd",
                    "capability",
                    "engine",
                    "acp_mode",
                    "callback",
                    "keep_open",
                    "inherit_context",
                    "merge_mode",
                    "reuse_session_id",
                ] {
                    if let Some(v) = args.get(key) {
                        fork_args[key] = v.clone();
                    }
                }
                // Auto-escalate `worktree: true` coding workers to flagship `grok-4.7` (when
                // resolvable) + enable Independent Diff Critic by default unless overridden.
                if let Some(explicit_model) = req_str(args, "model") {
                    fork_args["model"] = json!(explicit_model);
                } else if worktree && runtime.can_resolve_api_model("grok-4.7").await {
                    fork_args["model"] = json!("grok-4.7");
                }
                if let Some(explicit_critic) = args.get("critic").and_then(Value::as_bool) {
                    fork_args["critic"] = json!(explicit_critic);
                } else if worktree {
                    fork_args["critic"] = json!(true);
                }

                let out = runtime.run_session_open_from_provider(ctx, &fork_args).await;
                if background {
                    if let Some(guard) = scope_guard {
                        if out.ok {
                            if let Ok(parsed) = serde_json::from_str::<Value>(&out.content) {
                                if let Some(fork_sid) =
                                    parsed.get("session_id").and_then(Value::as_str)
                                {
                                    let _ = guard.detach_as(fork_sid);
                                }
                            }
                        }
                    }
                }
                // For synchronous execution, `scope_guard` drops right here (RAII release!).
                out
            }
            "status" => {
                if let Some(wid) = req_str(args, "work_id")
                    .or_else(|| req_str(args, "session_id"))
                    .or_else(|| req_str(args, "directive_id"))
                {
                    if let Some(fork) = runtime.get_fork(wid) {
                        return json_out(json!({ "ok": true, "kind": "fork", "worker": fork }));
                    }
                    if let Ok(Some(dir)) = self.service.directives().get_directive(wid) {
                        return json_out(
                            json!({ "ok": true, "kind": "directive", "directive": dir }),
                        );
                    }
                    if let Some(kernel) = self.service.autonomy_kernel() {
                        if let Ok(Some(job)) = kernel.jobs().get(wid) {
                            return json_out(json!({ "ok": true, "kind": "job", "job": job }));
                        }
                    }
                    return ToolExecutionOutput::err(format!("work item not found: {wid}"));
                }
                let snap = self.service.brains_status_payload();
                json_out(json!({
                    "ok": true,
                    "active_count": snap["active_count"],
                    "forks": snap["forks"],
                    "ephemeral_workers": snap["ephemeral_workers"],
                    "scope_locks": snap["scope_locks"],
                    "active_directives": snap["active_directives"],
                    "brains": snap["brains"],
                }))
            }
            "stop" => {
                let reason = args
                    .get("reason")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or("stopped via dispatch_work");
                let Some(wid) = req_str(args, "work_id")
                    .or_else(|| req_str(args, "session_id"))
                    .or_else(|| req_str(args, "directive_id"))
                else {
                    return ToolExecutionOutput::err("dispatch_work(stop) requires `work_id`");
                };
                let target_agent = req_str(args, "target_agent_id").unwrap_or(HUB_AGENT_ID);
                if wid.starts_with("dir_") {
                    match self.service.cancel_directive(wid, reason) {
                        Ok(rec) => json_out(json!({ "ok": true, "kind": "directive", "directive": rec })),
                        Err(err) => ToolExecutionOutput::err(err),
                    }
                } else if wid.starts_with("fork-") || wid.starts_with("bg-worker-") {
                    match self.service.stop_brain_for_agent(target_agent, wid, reason) {
                        Ok(v) => json_out(v),
                        Err(err) => ToolExecutionOutput::err(err),
                    }
                } else if wid.starts_with("job_") {
                    if let Some(kernel) = self.service.autonomy_kernel() {
                        match kernel.jobs().cancel(wid, reason) {
                            Ok(job) => json_out(json!({ "ok": true, "kind": "job", "job": job })),
                            Err(err) => ToolExecutionOutput::err(err),
                        }
                    } else {
                        ToolExecutionOutput::err("autonomy kernel is not attached")
                    }
                } else {
                    let stopped = runtime.stop(target_agent, wid);
                    self.service.scope_locks().release_by_work_id(wid);
                    json_out(json!({
                        "ok": true,
                        "work_id": wid,
                        "agent_id": target_agent,
                        "stopped": stopped,
                    }))
                }
            }
            "direct_link" => {
                let link_action = req_str(args, "link_action")
                    .unwrap_or("list")
                    .to_ascii_lowercase();
                let orch_action = match link_action.as_str() {
                    "open" => "open_direct_link",
                    "close" => "close_direct_link",
                    "list" => "list_direct_links",
                    other => {
                        return ToolExecutionOutput::err(format!(
                            "invalid direct_link `link_action` `{other}` (expected open|close|list)"
                        ));
                    }
                };
                let mut orch = json!({ "action": orch_action });
                for key in ["agent_a", "agent_b", "link_id", "task_id", "reason", "ttl_secs"] {
                    if let Some(v) = args.get(key) {
                        orch[key] = v.clone();
                    }
                }
                runtime.run_hub_orchestrate_from_provider(ctx, &orch).await
            }
            other => ToolExecutionOutput::err(format!(
                "unknown dispatch_work action `{other}` (expected run|status|stop|direct_link)"
            )),
        }
    }

    async fn exec_briefing(&self, args: &Value) -> ToolExecutionOutput {
        let include_host_health = args
            .get("include_host_health")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let default_dir_limit = if include_host_health { 5 } else { 10 };
        let default_evt_limit = if include_host_health { 5 } else { 10 };
        let dir_limit = args
            .get("directives_limit")
            .and_then(Value::as_u64)
            .unwrap_or(default_dir_limit)
            .clamp(1, 50) as usize;
        let evt_limit = args
            .get("events_limit")
            .and_then(Value::as_u64)
            .unwrap_or(default_evt_limit)
            .clamp(1, 50) as usize;
        let payload = self.service.brains_status_payload();
        let recent_directives_raw = self
            .service
            .directives()
            .list_directives(None, None, dir_limit)
            .unwrap_or_default();
        // Compact briefing digests: omit bulky multi-KB `goal`/`context` payloads from old
        // directives, merges, and shared facts so `hub_briefing` stays <5KB (zero disk spill,
        // zero truncation of `host_health`). Full detail stays available via `dispatch_work(status)`.
        let truncate_preview = |s: &str, max_chars: usize| -> String {
            let mut it = s.chars();
            let head: String = it.by_ref().take(max_chars).collect();
            if it.next().is_some() {
                format!("{head}…")
            } else {
                head
            }
        };
        let recent_directives: Vec<Value> = recent_directives_raw
            .iter()
            .map(|d| {
                let mut obj = json!({
                    "id": d.id,
                    "agent_id": d.agent_id,
                    "target_brain": d.target_brain,
                    "title": truncate_preview(&d.title, 100),
                    "status": d.status,
                    "priority": d.priority,
                    "updated_at": d.updated_at,
                });
                if !d.result_summary.trim().is_empty() {
                    obj["result_summary_preview"] =
                        json!(truncate_preview(d.result_summary.trim(), 220));
                }
                if !d.last_error.trim().is_empty() {
                    obj["last_error_preview"] =
                        json!(truncate_preview(d.last_error.trim(), 160));
                }
                obj
            })
            .collect();
        let merges_cap = if include_host_health { 4 } else { 8 };
        let recent_merges: Vec<Value> = payload["recent_merges"]
            .as_array()
            .map(|arr| {
                arr.iter()
                    .take(merges_cap)
                    .map(|m| {
                        let summary = m
                            .get("summary")
                            .and_then(Value::as_str)
                            .map(|s| truncate_preview(s.trim(), 200))
                            .unwrap_or_default();
                        json!({
                            "id": m["id"],
                            "branch_session_id": m["branch_session_id"],
                            "role": m["role"],
                            "status": m["status"],
                            "merge_mode": m["merge_mode"],
                            "consolidated": m["consolidated"],
                            "created_at": m["created_at"],
                            "summary_preview": summary,
                            "facts_count": m.get("facts").and_then(Value::as_array).map(|a| a.len()).unwrap_or(0),
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
        let facts_cap = if include_host_health { 6 } else { 12 };
        let shared_facts: Vec<Value> = payload["shared_facts"]
            .as_array()
            .map(|arr| {
                arr.iter()
                    .take(facts_cap)
                    .map(|f| {
                        let val_preview = f
                            .get("value")
                            .map(|v| match v {
                                Value::String(s) => truncate_preview(s.trim(), 160),
                                other => truncate_preview(&other.to_string(), 160),
                            })
                            .unwrap_or_default();
                        json!({
                            "fact_key": f["fact_key"],
                            "durable": f["durable"],
                            "updated_at": f["updated_at"],
                            "value_preview": val_preview,
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
        let choices = self
            .service
            .0
            .bus
            .list_choices_with_options(None, None, true, true);
        let approvals = self.service.0.runtime.list_pending_approvals();
        let pending_inbox_events = self
            .service
            .directives()
            .list_main_events(Some("pending"), false, evt_limit)
            .unwrap_or_default();
        let svc = self.service.clone();
        let (sensor, host_health) = tokio::join!(
            async move {
                tokio::task::spawn_blocking(move || svc.sense_system())
                    .await
                    .unwrap_or_default()
            },
            async move {
                if include_host_health {
                    Some(collect_host_health_snapshot().await)
                } else {
                    None
                }
            }
        );
        let mut resp = json!({
            "ok": true,
            "system_health": {
                "health_alerts": sensor.health_alerts,
                "feature_freeze_active": sensor.feature_freeze_active,
                "quota_exhausted_models": sensor.quota_exhausted_models,
            },
        });
        if let Some(hh) = host_health {
            resp["host_health"] = hh;
        }
        resp["brains"] = payload["brains"].clone();
        resp["forks"] = payload["forks"].clone();
        resp["active_count"] = payload["active_count"].clone();
        resp["active_directives"] = payload["active_directives"].clone();
        resp["unconsolidated_merges"] = payload["unconsolidated_merges"].clone();
        resp["pending_decisions"] = json!({
            "choices_count": choices.items.len(),
            "choices": choices.items,
            "approvals_count": approvals.len(),
            "approvals": approvals,
        });
        resp["pending_inbox_events"] = json!(pending_inbox_events);
        resp["recent_directives"] = json!(recent_directives);
        resp["recent_merges"] = json!(recent_merges);
        resp["shared_facts"] = json!(shared_facts);
        json_out(resp)
    }

    fn exec_decision_resolve(&self, args: &Value) -> ToolExecutionOutput {
        let Some(target_type) = req_str(args, "target_type") else {
            return ToolExecutionOutput::err("missing target_type (expected choice|approval)");
        };
        let Some(target_id) = req_str(args, "target_id") else {
            return ToolExecutionOutput::err("missing target_id");
        };
        match target_type {
            "choice" => {
                let mapped = json!({
                    "choice_id": target_id,
                    "selected_ids": args.get("selected_ids").cloned().unwrap_or_else(|| json!([])),
                    "custom_text": args.get("custom_text").cloned().unwrap_or(Value::Null),
                    "rationale": args.get("rationale").cloned().unwrap_or_else(|| json!("主脑确认选择")),
                });
                self.exec_decide_choice(&mapped)
            }
            "approval" => {
                let mapped = json!({
                    "approval_id": target_id,
                    "decision": args.get("decision").cloned().unwrap_or(Value::Null),
                    "rationale": args.get("rationale").cloned().unwrap_or_else(|| json!("主脑审批决策")),
                });
                self.exec_decide_approval(&mapped)
            }
            other => ToolExecutionOutput::err(format!(
                "invalid target_type `{other}` (expected choice|approval)"
            )),
        }
    }

    fn exec_directive_report(&self, ctx: &ToolContext, args: &Value) -> ToolExecutionOutput {
        if HubBrainRole::from_session_id(&ctx.session_id).is_none()
            && !ctx.session_id.starts_with("bg-")
        {
            return ToolExecutionOutput::err(
                "directive_report is intended for Hub execution brain sessions",
            );
        }
        let directive_id = req_str(args, "directive_id");
        let status_raw = args
            .get("status")
            .and_then(Value::as_str)
            .unwrap_or("done")
            .trim();
        let status = match DirectiveStatus::parse(status_raw) {
            Ok(s @ (DirectiveStatus::Done | DirectiveStatus::Failed | DirectiveStatus::WaitingDecision)) => {
                s
            }
            _ => {
                return ToolExecutionOutput::err(format!(
                    "invalid directive_report status `{status_raw}` (expected done|failed|waiting_decision)"
                ));
            }
        };
        let Some(summary) = req_str(args, "summary") else {
            return ToolExecutionOutput::err("missing summary");
        };
        let artifacts: Vec<String> = args
            .get("artifacts")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToOwned::to_owned)
                    .collect()
            })
            .unwrap_or_default();
        let urgent = args.get("urgent").and_then(Value::as_bool).unwrap_or(false);
        match self.service.report_directive_for_agent(
            &ctx.agent.id,
            &ctx.session_id,
            directive_id,
            status,
            summary,
            artifacts,
            urgent,
        ) {
            Ok((dir, ev)) => json_out(json!({
                "ok": true,
                "directive": dir,
                "event": ev,
            })),
            Err(err) => ToolExecutionOutput::err(err),
        }
    }

    async fn exec_report_feedback(&self, ctx: &ToolContext, args: &Value) -> ToolExecutionOutput {
        let action = args
            .get("action")
            .and_then(Value::as_str)
            .unwrap_or("report")
            .trim()
            .to_ascii_lowercase();
        match action.as_str() {
            "report" => {
                let Some(title) = req_str(args, "title") else {
                    return ToolExecutionOutput::err("report_feedback(report) requires `title`");
                };
                let detail = req_str(args, "detail").unwrap_or(title);
                let mut evidence = args.get("evidence").cloned().unwrap_or_else(|| json!({}));
                if let Some(obj) = evidence.as_object_mut() {
                    obj.entry("session_id".to_owned())
                        .or_insert_with(|| json!(ctx.session_id));
                }
                let input = SubmitFeedbackInput {
                    title: title.to_owned(),
                    detail: detail.to_owned(),
                    category: req_str(args, "category").map(ToOwned::to_owned),
                    severity: req_str(args, "severity").map(ToOwned::to_owned),
                    fingerprint: req_str(args, "fingerprint").map(ToOwned::to_owned),
                    project: req_str(args, "project").map(ToOwned::to_owned),
                    evidence: Some(evidence),
                    reporter_agent_id: ctx.agent.id.clone(),
                    reporter_name: ctx.agent.display_name().to_owned(),
                    existing_group_seq: None,
                };
                match self.service.submit_feedback(input).await {
                    Ok(FeedbackSubmitOutcome::Accepted { record }) => json_out(json!({
                        "ok": true,
                        "outcome": "accepted",
                        "feedback": record,
                        "message": "已在「任务」中心创建故障/优化任务卡并交由智能中枢后台分诊处理。"
                    })),
                    Ok(FeedbackSubmitOutcome::ReportedToFeedbackGroup {
                        record,
                        group_id,
                        seq,
                    }) => json_out(json!({
                        "ok": true,
                        "outcome": "reported_to_feedback_group",
                        "group_id": group_id,
                        "seq": seq,
                        "feedback": record,
                        "message": "已脱敏上报至跨端反馈群，等待官方研发中枢巡检建单（普通客户端不创建本地平台工单）。"
                    })),
                    Ok(FeedbackSubmitOutcome::SuppressedClientLocal { record, reason }) => {
                        json_out(json!({
                            "ok": true,
                            "outcome": "suppressed_client_local",
                            "feedback": record,
                            "reason": reason,
                        }))
                    }
                    Ok(FeedbackSubmitOutcome::Deduplicated { record }) => json_out(json!({
                        "ok": true,
                        "outcome": "deduplicated",
                        "feedback": record,
                        "message": "同类问题在 24h 内已存在活跃反馈，已自动合并计数（未重复唤醒中枢）。"
                    })),
                    Ok(FeedbackSubmitOutcome::RateLimited {
                        limit_per_hour,
                        reason,
                    }) => json_out(json!({
                        "ok": false,
                        "outcome": "rate_limited",
                        "limit_per_hour": limit_per_hour,
                        "reason": reason,
                    })),
                    Ok(FeedbackSubmitOutcome::RejectedNoise { reason }) => json_out(json!({
                        "ok": false,
                        "outcome": "rejected_noise",
                        "reason": reason,
                    })),
                    Err(err) => ToolExecutionOutput::err(err),
                }
            }
            "list" => {
                let status = req_str(args, "status");
                let limit = args
                    .get("limit")
                    .and_then(Value::as_u64)
                    .unwrap_or(20)
                    .clamp(1, 100) as usize;
                match self.service.feedback().list(status, limit) {
                    Ok(items) => json_out(json!({
                        "ok": true,
                        "group_id": crate::local_groups::BUILTIN_FEEDBACK_GROUP_ID,
                        "total": items.len(),
                        "items": items,
                    })),
                    Err(err) => ToolExecutionOutput::err(err),
                }
            }
            "triage" => {
                if !ctx.agent.is_hub {
                    return ToolExecutionOutput::err(
                        "report_feedback(action=\"triage\") is restricted to intelligence-hub",
                    );
                }
                let Some(feedback_id) = req_str(args, "feedback_id") else {
                    return ToolExecutionOutput::err("triage requires `feedback_id`");
                };
                let Some(triage_level) = req_str(args, "triage_level") else {
                    return ToolExecutionOutput::err(
                        "triage requires `triage_level` (L1_rule|L2_forge|L3_ticket|L4_owner)",
                    );
                };
                let Some(summary) = req_str(args, "summary") else {
                    return ToolExecutionOutput::err("triage requires `summary`");
                };
                match self
                    .service
                    .triage_feedback(
                        feedback_id,
                        triage_level,
                        summary,
                        req_str(args, "assigned_agent_id"),
                        req_str(args, "ticket_ref"),
                        req_str(args, "dispatch_goal"),
                        args.get("priority").and_then(Value::as_i64),
                    )
                    .await
                {
                    Ok((record, directive)) => json_out(json!({
                        "ok": true,
                        "feedback": record,
                        "dispatched_directive": directive,
                    })),
                    Err(err) => ToolExecutionOutput::err(err),
                }
            }
            "resolve" => {
                if !ctx.agent.is_hub {
                    return ToolExecutionOutput::err(
                        "report_feedback(action=\"resolve\") is restricted to intelligence-hub",
                    );
                }
                let Some(feedback_id) = req_str(args, "feedback_id") else {
                    return ToolExecutionOutput::err("resolve requires `feedback_id`");
                };
                let Some(summary) = req_str(args, "summary") else {
                    return ToolExecutionOutput::err("resolve requires `summary`");
                };
                let status = req_str(args, "status").unwrap_or("resolved");
                let artifacts: Vec<String> = args
                    .get("artifacts")
                    .and_then(Value::as_array)
                    .map(|arr| {
                        arr.iter()
                            .filter_map(Value::as_str)
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .map(ToOwned::to_owned)
                            .collect()
                    })
                    .unwrap_or_default();
                match self
                    .service
                    .resolve_feedback(
                        feedback_id,
                        status,
                        req_str(args, "triage_level"),
                        summary,
                        &artifacts,
                        None,
                    )
                    .await
                {
                    Ok(record) => json_out(json!({
                        "ok": true,
                        "feedback": record,
                    })),
                    Err(err) => ToolExecutionOutput::err(err),
                }
            }
            other => ToolExecutionOutput::err(format!(
                "unknown report_feedback action `{other}` (expected report|list|triage|resolve)"
            )),
        }
    }

    async fn exec_overview(&self, args: &Value) -> ToolExecutionOutput {
        let inner = &self.service.0;
        let agents = inner.runtime.agents().list().unwrap_or_default();
        let specialists: Vec<Value> = agents
            .iter()
            .filter(|a| !a.is_hub)
            .map(|a| {
                json!({
                    "id": a.id,
                    "name": a.name,
                    "nickname": a.nickname,
                    "is_protected": is_protected_system_agent_id(&a.id),
                    "category": a.effective_category(),
                    "model": a.model,
                    "plugins": a.plugins,
                    "trigger": a.trigger,
                    "owned_projects": a.owned_projects,
                })
            })
            .collect();
        let choices = inner.bus.list_choices_with_options(None, None, true, true);
        let approvals = inner.runtime.list_pending_approvals();
        let (plugin_stats, _) = inner.plugins.list_all().await;
        let devices = inner.devices.list().unwrap_or_default();
        let include_offline = req_bool(args, "include_offline").unwrap_or(false);
        let friction_limit = parse_friction_limit(args);
        let verbose_friction = req_bool(args, "verbose_friction").unwrap_or(false);
        let (devices_json, devices_offline_count) =
            device_overview_slice(&devices, include_offline);
        let evolution_overview = self.service.autonomy_kernel().map(|kernel| {
            let active_genes = kernel.fitness().list_genes(Some("active"), 10).unwrap_or_default();
            let recent_runs =
                crate::autonomy::evolution::list_evolution_runs(kernel.db(), 6).unwrap_or_default();
            let today_fitness = kernel.daily_fitness().ok();
            json!({
                "active_genes_count": active_genes.len(),
                "recent_runs": recent_runs,
                "today_fitness": today_fitness,
            })
        });
        let svc = self.service.clone();
        let sensor = tokio::task::spawn_blocking(move || svc.sense_system())
            .await
            .unwrap_or_default();
        let active_schedules = inner
            .runtime
            .schedules()
            .list(None, false, 50)
            .unwrap_or_default();
        let recent_friction_raw: Vec<FrictionEventRow> = inner
            .runtime
            .archive()
            .list_friction_events(None, None, MAX_FRICTION_LIMIT)
            .unwrap_or_default()
            .into_iter()
            // 摩擦传感器去噪：mind-* 脑窗 / compact-* 系统压缩会话的例行 bash
            // 探针（cold_discovery_tax / tool_error_burst）是系统自检噪声，
            // 不进入面向用户的 recent_friction 展示与计数。
            .filter(|f| !is_system_introspection_session(&f.session_id))
            .collect();
        let (recent_friction, recent_friction_total) =
            compact_recent_friction(&recent_friction_raw, friction_limit, verbose_friction);
        let hub_autonomy = self.service.compact_autonomy_status_snapshot(&sensor);
        let strategic_mind_files =
            mind::list_mind_files(self.service.workspace_root()).unwrap_or_default();

        json_out(json!({
            "ok": true,
            "gatekeeper_policy": self.service.policy(),
            "pending_choices_count": choices.items.len(),
            "pending_choices": choices.items,
            "pending_approvals_count": approvals.len(),
            "pending_approvals": approvals,
            "specialists_count": specialists.len(),
            "specialists": specialists,
            "plugins_summary": plugin_stats,
            "devices_count": devices.len(),
            "devices_online_count": devices.len() - devices_offline_count,
            "devices_offline_count": devices_offline_count,
            "devices": devices_json,
            "evolution_overview": evolution_overview,
            "llm_health": sensor.llm_health,
            "active_schedules": active_schedules,
            "recent_friction": recent_friction,
            "recent_friction_total": recent_friction_total,
            "hub_autonomy": hub_autonomy,
            "strategic_mind_files": strategic_mind_files,
        }))
    }

    async fn exec_manage_experts(&self, args: &Value) -> ToolExecutionOutput {
        let inner = &self.service.0;
        let action = args.get("action").and_then(Value::as_str).unwrap_or("list");
        match action {
            "list" => {
                let agents = match inner.runtime.agents().list() {
                    Ok(v) => v,
                    Err(err) => return ToolExecutionOutput::err(err.to_string()),
                };
                let rows: Vec<Value> = agents
                    .into_iter()
                    .map(|a| {
                        json!({
                            "id": a.id,
                            "name": a.name,
                            "nickname": a.nickname,
                            "is_hub": a.is_hub,
                            "is_protected": is_protected_system_agent_id(&a.id),
                            "category": a.effective_category(),
                            "model": a.model,
                            "device_id": a.device_id,
                            "workspace": a.workspace,
                            "plugins": a.plugins,
                            "trigger": a.trigger,
                            "owned_projects": a.owned_projects,
                        })
                    })
                    .collect();
                json_out(json!({ "ok": true, "experts": rows }))
            }
            "inspect" => {
                let Some(aid) = req_str(args, "agent_id") else {
                    return ToolExecutionOutput::err("missing agent_id");
                };
                let cfg = match inner.runtime.agents().get(aid) {
                    Ok(c) => c,
                    Err(err) => return ToolExecutionOutput::err(err.to_string()),
                };
                let sessions = inner.runtime.sessions().list(aid).unwrap_or_default();
                json_out(json!({ "ok": true, "agent": cfg, "sessions": sessions }))
            }
            "update_config" => {
                let Some(aid) = req_str(args, "agent_id") else {
                    return ToolExecutionOutput::err("missing agent_id");
                };
                let mut cfg = match inner.runtime.agents().get(aid) {
                    Ok(c) => c,
                    Err(err) => return ToolExecutionOutput::err(err.to_string()),
                };
                if let Some(name) = args.get("name").and_then(Value::as_str) {
                    cfg.name = name.trim().to_owned();
                }
                if let Some(nick) = args.get("nickname").and_then(Value::as_str) {
                    cfg.nickname =
                        astmora_core::domain::agent::normalize_agent_nickname(Some(nick));
                }
                if let Some(desc) = args.get("description").and_then(Value::as_str) {
                    cfg.description = desc.trim().to_owned();
                }
                if let Some(model) = args.get("model").and_then(Value::as_str) {
                    let trimmed = model.trim();
                    cfg.model = (!trimmed.is_empty()).then(|| trimmed.to_owned());
                }
                if let Some(ws) = args.get("workspace").and_then(Value::as_str) {
                    let trimmed = ws.trim();
                    cfg.workspace = (!trimmed.is_empty()).then(|| trimmed.to_owned());
                }
                if let Some(dev) = args.get("device_id").and_then(Value::as_str) {
                    let trimmed = dev.trim();
                    cfg.device_id = (!trimmed.is_empty()).then(|| trimmed.to_owned());
                }
                if let Some(trig_raw) = args.get("trigger").and_then(Value::as_str) {
                    cfg.trigger = match trig_raw.trim().to_ascii_lowercase().as_str() {
                        "event_only" => TriggerMode::EventOnly,
                        "condition_probe" | "patrol_probe" => TriggerMode::ConditionProbe,
                        "proactive_pulse" | "life_pulse" => TriggerMode::ProactivePulse,
                        other => {
                            return ToolExecutionOutput::err(format!(
                                "invalid trigger mode `{other}` (expected event_only|condition_probe|proactive_pulse)"
                            ));
                        }
                    };
                }
                if let Some(arr) = args.get("owned_projects").and_then(Value::as_array) {
                    let mut next = Vec::new();
                    for item in arr {
                        if let Some(s) = item.as_str() {
                            let trimmed = s.trim();
                            if !trimmed.is_empty() && !next.iter().any(|x| x == trimmed) {
                                next.push(trimmed.to_owned());
                            }
                        }
                    }
                    cfg.owned_projects = next;
                }
                if let Some(arr) = args.get("plugins").and_then(Value::as_array) {
                    cfg.plugins = arr
                        .iter()
                        .filter_map(Value::as_str)
                        .map(|s| s.trim().to_owned())
                        .filter(|s| !s.is_empty())
                        .collect();
                }
                cfg.updated_at = chrono::Utc::now();
                if let Err(err) = inner.runtime.agents().save(&cfg) {
                    return ToolExecutionOutput::err(err.to_string());
                }
                if let Some(groups) = self.service.attached_groups() {
                    groups.spawn_account_mesh_all_reconcile(true);
                }
                json_out(json!({ "ok": true, "agent": cfg }))
            }
            "open_session" => {
                let Some(aid) = req_str(args, "agent_id") else {
                    return ToolExecutionOutput::err("missing agent_id");
                };
                let title = args
                    .get("title")
                    .and_then(Value::as_str)
                    .unwrap_or("中枢委派任务");
                let sid = format!("task-{}", &uuid::Uuid::new_v4().simple().to_string()[..8]);
                let now = chrono::Utc::now();
                let mut sess = HotSession::new_main(aid);
                sess.id = sid.clone();
                sess.kind = SessionKind::Fork;
                sess.parent_session_id = Some(MAIN_SESSION_ID.to_owned());
                sess.goal = Some(title.to_owned());
                sess.created_at = now;
                sess.updated_at = now;
                if let Err(err) = inner.runtime.sessions().create(&sess).await {
                    return ToolExecutionOutput::err(err.to_string());
                }
                json_out(json!({ "ok": true, "agent_id": aid, "session_id": sid }))
            }
            "retire" => {
                let Some(aid) = req_str(args, "agent_id") else {
                    return ToolExecutionOutput::err("missing agent_id");
                };
                if is_protected_system_agent_id(aid) {
                    return ToolExecutionOutput::err(format!(
                        "agent `{aid}` is a protected system officer and cannot be retired"
                    ));
                }
                if let Err(err) = inner.runtime.agents().delete(aid) {
                    return ToolExecutionOutput::err(err.to_string());
                }
                if let Some(groups) = self.service.attached_groups() {
                    groups.spawn_account_mesh_all_reconcile(true);
                }
                json_out(json!({ "ok": true, "retired": aid }))
            }
            other => {
                ToolExecutionOutput::err(format!("unknown hub_manage_experts action `{other}`"))
            }
        }
    }

    async fn exec_manage_plugins(&self, args: &Value) -> ToolExecutionOutput {
        let plugins = &self.service.0.plugins;
        let action = args.get("action").and_then(Value::as_str).unwrap_or("list");
        match action {
            "list" => {
                let (summary, records) = plugins.list_all().await;
                json_out(json!({ "ok": true, "summary": summary, "plugins": records }))
            }
            "enable" | "disable" | "update_config" => {
                let Some(id) = req_str(args, "plugin_id") else {
                    return ToolExecutionOutput::err("missing plugin_id");
                };
                let enabled = match action {
                    "enable" => Some(true),
                    "disable" => Some(false),
                    _ => args.get("enabled").and_then(Value::as_bool),
                };
                let values: BTreeMap<String, Value> = args
                    .get("values")
                    .and_then(Value::as_object)
                    .map(|m| m.iter().map(|(k, v)| (k.clone(), v.clone())).collect())
                    .unwrap_or_default();
                match plugins
                    .update_config(id, UpdatePluginConfigRequest { enabled, values })
                    .await
                {
                    Ok(rec) => json_out(json!({ "ok": true, "plugin": rec })),
                    Err(err) => ToolExecutionOutput::err(err),
                }
            }
            "list_market" => json_out(json!({ "ok": true, "market": plugins.list_market().await })),
            "sync_market" => json_out(json!({ "ok": true, "market": plugins.sync_market().await })),
            "install_plugin" => {
                let Some(id) = req_str(args, "plugin_id") else {
                    return ToolExecutionOutput::err("missing plugin_id");
                };
                let src = args.get("source_id").and_then(Value::as_str);
                let ver = args.get("version").and_then(Value::as_str);
                match plugins.install_market_plugin(src, id, ver).await {
                    Ok(rec) => json_out(json!({ "ok": true, "plugin": rec })),
                    Err(err) => ToolExecutionOutput::err(err),
                }
            }
            "install_blueprint" => {
                let Some(id) = req_str(args, "plugin_id") else {
                    return ToolExecutionOutput::err("missing plugin_id");
                };
                let src = args.get("source_id").and_then(Value::as_str);
                match plugins.install_market_blueprint(src, id).await {
                    Ok((bp, installed_plugins)) => json_out(
                        json!({ "ok": true, "blueprint": bp.id, "installed_plugins": installed_plugins }),
                    ),
                    Err(err) => ToolExecutionOutput::err(err),
                }
            }
            "uninstall" => {
                let Some(id) = req_str(args, "plugin_id") else {
                    return ToolExecutionOutput::err("missing plugin_id");
                };
                match plugins.uninstall_market_plugin(id).await {
                    Ok(()) => json_out(json!({ "ok": true, "uninstalled": id })),
                    Err(err) => ToolExecutionOutput::err(err),
                }
            }
            other => {
                ToolExecutionOutput::err(format!("unknown hub_manage_plugins action `{other}`"))
            }
        }
    }

    fn exec_strategic_mind(&self, args: &Value) -> ToolExecutionOutput {
        let ws = self.service.workspace_root();
        let action = args.get("action").and_then(Value::as_str).unwrap_or("list");
        let max_chars = args
            .get("max_chars")
            .and_then(Value::as_u64)
            .unwrap_or(16_000) as usize;
        match action {
            "list" => match mind::list_mind_files(ws) {
                Ok(files) => json_out(json!({ "ok": true, "files": files })),
                Err(err) => ToolExecutionOutput::err(err),
            },
            "read" => {
                let Some(file) = req_str(args, "file") else {
                    return ToolExecutionOutput::err("missing file");
                };
                match mind::read_mind_file(ws, file, max_chars) {
                    Ok(doc) => json_out(json!({ "ok": true, "doc": doc })),
                    Err(err) => ToolExecutionOutput::err(err),
                }
            }
            "write" => {
                let Some(file) = req_str(args, "file") else {
                    return ToolExecutionOutput::err("missing file");
                };
                let Some(content) = args.get("content").and_then(Value::as_str) else {
                    return ToolExecutionOutput::err("missing content");
                };
                match mind::write_mind_file(ws, file, content) {
                    Ok(mut doc) => {
                        maybe_rotate_reflection_log_after_mutation(ws, file, &mut doc);
                        json_out(json!({ "ok": true, "doc": doc }))
                    }
                    Err(err) => ToolExecutionOutput::err(err),
                }
            }
            "append" => {
                let Some(file) = req_str(args, "file") else {
                    return ToolExecutionOutput::err("missing file");
                };
                let Some(section) = args
                    .get("section")
                    .or_else(|| args.get("content"))
                    .and_then(Value::as_str)
                else {
                    return ToolExecutionOutput::err("missing section");
                };
                match mind::append_mind_file(ws, file, section) {
                    Ok(mut doc) => {
                        maybe_rotate_reflection_log_after_mutation(ws, file, &mut doc);
                        json_out(json!({ "ok": true, "doc": doc }))
                    }
                    Err(err) => ToolExecutionOutput::err(err),
                }
            }
            "read_project_doc" => {
                let Some(slug) = req_str(args, "project_slug").or_else(|| req_str(args, "project"))
                else {
                    return ToolExecutionOutput::err("missing project_slug");
                };
                let doc_file = args
                    .get("file")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or("ROADMAP.md");
                match mind::read_project_doc(ws, slug, doc_file, max_chars) {
                    Ok(doc) => json_out(json!({ "ok": true, "doc": doc })),
                    Err(err) => ToolExecutionOutput::err(err),
                }
            }
            other => {
                ToolExecutionOutput::err(format!("unknown hub_strategic_mind action `{other}`"))
            }
        }
    }

    fn exec_manage_schedules(&self, args: &Value) -> ToolExecutionOutput {
        let rt = &self.service.0.runtime;
        let action = args.get("action").and_then(Value::as_str).unwrap_or("list");
        match action {
            "list" => {
                let agent_id = args
                    .get("agent_id")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                let include_inactive = args
                    .get("include_inactive")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let limit = args.get("limit").and_then(Value::as_u64).unwrap_or(50) as usize;
                match rt.schedules().list(agent_id, include_inactive, limit) {
                    Ok(items) => json_out(json!({ "ok": true, "schedules": items })),
                    Err(err) => ToolExecutionOutput::err(err.to_string()),
                }
            }
            "create" => {
                let agent_id = args
                    .get("agent_id")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or(HUB_AGENT_ID)
                    .to_owned();
                let Some(content) = req_str(args, "content") else {
                    return ToolExecutionOutput::err("missing content");
                };
                let target_raw = args
                    .get("target")
                    .and_then(Value::as_str)
                    .unwrap_or("background");
                let target = match ScheduleTarget::parse(target_raw) {
                    Ok(t) => t,
                    Err(err) => return ToolExecutionOutput::err(err.to_string()),
                };
                let delay = match args.get("delay") {
                    Some(v) if !v.is_null() => {
                        let Some(amount) = v.get("amount").and_then(Value::as_u64) else {
                            return ToolExecutionOutput::err(
                                "delay.amount must be a positive integer",
                            );
                        };
                        let unit_raw = v.get("unit").and_then(Value::as_str).unwrap_or("");
                        let unit = match DelayUnit::parse(unit_raw) {
                            Ok(u) => u,
                            Err(err) => return ToolExecutionOutput::err(err.to_string()),
                        };
                        Some(ScheduleDelay { amount, unit })
                    }
                    _ => None,
                };
                let run_at = match args.get("run_at").and_then(Value::as_str) {
                    Some(raw) if !raw.trim().is_empty() => match parse_run_at(raw) {
                        Ok(dt) => Some(dt),
                        Err(err) => return ToolExecutionOutput::err(err.to_string()),
                    },
                    _ => None,
                };
                let cron = args
                    .get("cron")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToOwned::to_owned);
                let capability = args
                    .get("capability")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToOwned::to_owned);
                match rt.create_schedule(
                    CreateScheduleRequest {
                        agent_id,
                        target,
                        content: content.to_owned(),
                        capability,
                        delay,
                        run_at,
                        cron,
                        created_by: HUB_AGENT_ID.to_owned(),
                    },
                    None,
                ) {
                    Ok(sched) => json_out(json!({ "ok": true, "schedule": sched })),
                    Err(err) => ToolExecutionOutput::err(err.to_string()),
                }
            }
            "cancel" => {
                let Some(schedule_id) = req_str(args, "schedule_id") else {
                    return ToolExecutionOutput::err("missing schedule_id");
                };
                match rt.cancel_schedule(schedule_id, None, None) {
                    Ok(sched) => json_out(json!({ "ok": true, "schedule": sched })),
                    Err(err) => ToolExecutionOutput::err(err.to_string()),
                }
            }
            other => {
                ToolExecutionOutput::err(format!("unknown hub_manage_schedules action `{other}`"))
            }
        }
    }

    async fn exec_manage_autonomy(&self, args: &Value) -> ToolExecutionOutput {
        let action = args
            .get("action")
            .and_then(Value::as_str)
            .unwrap_or("status");
        match action {
            "status" => {
                let svc = self.service.clone();
                let mut snap = tokio::task::spawn_blocking(move || svc.autonomy_status_snapshot())
                    .await
                    .unwrap_or_else(|_| json!({}));
                if let Some(obj) = snap.as_object_mut() {
                    obj.insert("ok".to_owned(), Value::Bool(true));
                }
                json_out(snap)
            }
            "update_policy" => {
                let mut next = self.service.autonomy_policy();
                if let Some(v) = args.get("enabled").and_then(Value::as_bool) {
                    next.enabled = v;
                }
                if let Some(v) = args.get("sensor_interval_secs").and_then(Value::as_u64) {
                    next.sensor_interval_secs = v;
                }
                if let Some(v) = args.get("self_heal_cooldown_secs").and_then(Value::as_u64) {
                    next.self_heal_cooldown_secs = v;
                }
                if let Some(v) = args.get("cycle_timeout_secs").and_then(Value::as_u64) {
                    next.cycle_timeout_secs = v;
                }
                if let Some(v) = args.get("allow_self_evolution").and_then(Value::as_bool) {
                    next.allow_self_evolution = v;
                }
                if let Some(v) = args.get("fixed_brain_windows").and_then(Value::as_bool) {
                    next.fixed_brain_windows = v;
                }
                if let Some(v) = args.get("auto_promote_long_term").and_then(Value::as_bool) {
                    next.auto_promote_long_term = v;
                }
                if let Some(v) = args.get("proactive_patrol_enabled").and_then(Value::as_bool) {
                    next.proactive_patrol_enabled = v;
                }
                if let Some(v) = args.get("proactive_patrol_idle_mins").and_then(Value::as_u64) {
                    next.proactive_patrol_idle_mins = v;
                }
                if let Some(v) = args.get("proactive_patrol_daily_cap").and_then(Value::as_u64) {
                    next.proactive_patrol_daily_cap = v as u32;
                }
                if let Some(v) = args.get("research_model").and_then(Value::as_str) {
                    let trimmed = v.trim();
                    next.research_model = (!trimmed.is_empty()).then(|| trimmed.to_owned());
                }
                if let Some(v) = args
                    .get("dispatch_model")
                    .or_else(|| args.get("tactical_model"))
                    .and_then(Value::as_str)
                {
                    let trimmed = v.trim();
                    next.dispatch_model = (!trimmed.is_empty()).then(|| trimmed.to_owned());
                }
                if let Some(v) = args.get("action_model").and_then(Value::as_str) {
                    let trimmed = v.trim();
                    next.action_model = (!trimmed.is_empty()).then(|| trimmed.to_owned());
                }
                if let Some(v) = args.get("forge_model").and_then(Value::as_str) {
                    let trimmed = v.trim();
                    next.forge_model = (!trimmed.is_empty()).then(|| trimmed.to_owned());
                }
                if let Some(v) = args.get("ops_model").and_then(Value::as_str) {
                    let trimmed = v.trim();
                    next.ops_model = (!trimmed.is_empty()).then(|| trimmed.to_owned());
                }
                if let Some(v) = args.get("brain_max_hot_entries").and_then(Value::as_u64) {
                    next.brain_max_hot_entries = v as usize;
                }
                if let Some(v) = args
                    .get("max_dirty_files_before_freeze")
                    .and_then(Value::as_u64)
                {
                    next.max_dirty_files_before_freeze = v as usize;
                }
                match self.service.update_autonomy_policy(next) {
                    Ok(saved) => json_out(json!({ "ok": true, "policy": saved })),
                    Err(err) => ToolExecutionOutput::err(err.to_string()),
                }
            }
            "pulse_now" => {
                let raw_mode = args
                    .get("mode")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or("ops")
                    .to_ascii_lowercase();
                let wait = args.get("wait").and_then(Value::as_bool).unwrap_or(false);
                let reason = args
                    .get("reason")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or("hub_tool_pulse")
                    .to_owned();
                if raw_mode == "evolve" {
                    let Some(kernel) = self.service.autonomy_kernel() else {
                        return ToolExecutionOutput::err("autonomy kernel is not attached");
                    };
                    if wait {
                        match kernel.run_evolution_cycle(&reason).await {
                            Ok(run) => json_out(json!({ "ok": true, "run": run })),
                            Err(err) => ToolExecutionOutput::err(err),
                        }
                    } else {
                        tokio::spawn(async move {
                            if let Err(err) = kernel.run_evolution_cycle(&reason).await {
                                tracing::warn!(%err, "background hub evolution pulse failed");
                            }
                        });
                        json_out(json!({ "ok": true, "accepted": true, "mode": "evolve" }))
                    }
                } else {
                    let (target_brain, title, goal) = match raw_mode.as_str() {
                        "ops" | "self_heal" | "heal" | "reflect" | "self_reflect" => (
                            BRAIN_OPS_SESSION_ID,
                            format!("运维巡检与自愈脉冲 ({raw_mode})"),
                            format!("执行一次运维巡检、异常检查与自我反思建议（触发原因：{reason}），并在完成后通过 `directive_report` 汇报。"),
                        ),
                        "dispatch" | "tactical" | "tactical_plan" | "plan" => (
                            BRAIN_OPS_SESSION_ID,
                            format!("队列巡检与推进脉冲 ({raw_mode})"),
                            format!("盘点项目与任务队列推进情况（触发原因：{reason}），并在完成后通过 `directive_report` 汇报。"),
                        ),
                        "research" | "explore" | "strategic_explore" | "vision" => (
                            BRAIN_OPS_SESSION_ID,
                            format!("战略探索与进化巡检脉冲 ({raw_mode})"),
                            format!("围绕近期工作与技术路线开展只读诊断与战略建议（触发原因：{reason}），并在完成后通过 `directive_report` 汇报。"),
                        ),
                        other => {
                            return ToolExecutionOutput::err(format!(
                                "invalid pulse mode `{other}` (expected ops|dispatch|research|evolve)"
                            ));
                        }
                    };
                    match self.service.dispatch_directive(CreateDirectiveInput {
                        agent_id: Some(HUB_AGENT_ID.to_owned()),
                        target_brain: target_brain.to_owned(),
                        title,
                        goal,
                        context: Some(json!({ "pulse_mode": raw_mode, "reason": reason })),
                        priority: Some(60),
                        source: Some("pulse".to_owned()),
                    }) {
                        Ok(rec) => json_out(json!({
                            "ok": true,
                            "accepted": true,
                            "mode": raw_mode,
                            "directive": rec,
                        })),
                        Err(err) => ToolExecutionOutput::err(err),
                    }
                }
            }
            "set_project_autonomy" => {
                ToolExecutionOutput::err("内置项目管理模块已下线，请改用外部 Studio MCP")
            }
            other => {
                ToolExecutionOutput::err(format!("unknown hub_manage_autonomy action `{other}`"))
            }
        }
    }

    fn exec_decide_choice(&self, args: &Value) -> ToolExecutionOutput {
        let Some(choice_id) = req_str(args, "choice_id") else {
            return ToolExecutionOutput::err("missing choice_id");
        };
        let selected_ids: Vec<String> = args
            .get("selected_ids")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(Value::as_str)
                    .map(ToOwned::to_owned)
                    .collect()
            })
            .unwrap_or_default();
        let custom_text = args
            .get("custom_text")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned);
        let rationale = args
            .get("rationale")
            .and_then(Value::as_str)
            .unwrap_or("智能中枢根据当前上下文自动代决。")
            .trim()
            .to_owned();

        match self.service.0.bus.answer_choice_by(
            choice_id,
            selected_ids.clone(),
            custom_text.clone(),
            HUB_AGENT_ID,
        ) {
            Ok(card) => {
                let rec = HubDecisionRecord::new(
                    HubDecisionKind::Choice,
                    &card.id,
                    &card.agent_id,
                    &card.title,
                    HubDecisionStatus::AutoResolved,
                    json!({ "selected_ids": selected_ids, "custom_text": custom_text }),
                    &rationale,
                    true,
                );
                self.service.record_decision(&rec);
                if self.service.policy().notify_on_auto_decision {
                    let _ = self.service.0.bus.publish_notice(NewNotice {
                        level: ServiceNoticeLevel::Info,
                        attention_level: AttentionLevel::L1,
                        category: "hub_gatekeeper".into(),
                        title: format!("中枢代决：{}", card.title),
                        detail: rationale,
                        agent_id: card.agent_id.clone(),
                        agent_name: card.agent_name.clone().unwrap_or_default(),
                        session_id: card.session_id.clone(),
                        deduplicate: false,
                    });
                }
                json_out(json!({ "ok": true, "choice": card }))
            }
            Err(err) => ToolExecutionOutput::err(err.to_string()),
        }
    }

    fn exec_decide_approval(&self, args: &Value) -> ToolExecutionOutput {
        let Some(approval_id) = req_str(args, "approval_id") else {
            return ToolExecutionOutput::err("missing approval_id");
        };
        let Some(decision_raw) = req_str(args, "decision") else {
            return ToolExecutionOutput::err("missing decision");
        };
        let rationale = args
            .get("rationale")
            .and_then(Value::as_str)
            .unwrap_or("智能中枢预审决策")
            .trim()
            .to_owned();

        let pending = self
            .service
            .0
            .runtime
            .list_pending_approvals()
            .into_iter()
            .find(|a| a.id == approval_id);
        let Some(req) = pending else {
            return ToolExecutionOutput::err(format!("pending approval `{approval_id}` not found"));
        };

        let policy = self.service.policy();
        if let Some(red_line) = approval_red_line_reason(
            &policy,
            &req.agent_id,
            req.risk,
            Some(&req.approval_key),
            req.category.as_deref(),
            req.source.as_deref(),
        ) {
            return ToolExecutionOutput::err(red_line);
        }

        let decision = match decision_raw.trim().to_ascii_lowercase().as_str() {
            "allow_once" | "once" => ApprovalDecision::AllowOnce,
            "allow_session" | "session" => ApprovalDecision::AllowSession,
            "deny" | "reject" => ApprovalDecision::Deny {
                reason: Some(rationale.clone()),
            },
            "allow_project" | "always" => {
                return ToolExecutionOutput::err(
                    "security red line: hub cannot grant permanent allow_project rules",
                );
            }
            other => {
                return ToolExecutionOutput::err(format!(
                    "invalid hub approval decision `{other}` (expected allow_once, allow_session, or deny)"
                ));
            }
        };

        match self
            .service
            .0
            .runtime
            .resolve_approval_checked(approval_id, decision)
        {
            Ok(true) => {
                self.service.clear_approval_reviewing(approval_id);
                let rec = HubDecisionRecord::new(
                    HubDecisionKind::Approval,
                    &req.id,
                    &req.agent_id,
                    format!("{} ({})", req.tool_name, req.risk),
                    HubDecisionStatus::AutoResolved,
                    json!({ "decision": decision_raw }),
                    &rationale,
                    false,
                );
                self.service.record_decision(&rec);
                if policy.notify_on_auto_decision {
                    let _ = self.service.0.bus.publish_notice(NewNotice {
                        level: ServiceNoticeLevel::Info,
                        attention_level: AttentionLevel::L1,
                        category: "hub_gatekeeper".into(),
                        title: format!("中枢已预审审批：{} ({decision_raw})", req.tool_name),
                        detail: rationale,
                        agent_id: req.agent_id.clone(),
                        agent_name: req.agent_id.clone(),
                        session_id: req.session_id.clone(),
                        deduplicate: false,
                    });
                }
                json_out(
                    json!({ "ok": true, "approval_id": approval_id, "decision": decision_raw }),
                )
            }
            Ok(false) => ToolExecutionOutput::err(format!(
                "pending approval `{approval_id}` already resolved"
            )),
            Err(err) => ToolExecutionOutput::err(err),
        }
    }

    fn exec_escalate_to_user(&self, args: &Value) -> ToolExecutionOutput {
        let Some(target_type) = req_str(args, "target_type") else {
            return ToolExecutionOutput::err("missing target_type");
        };
        let Some(target_id) = req_str(args, "target_id") else {
            return ToolExecutionOutput::err("missing target_id");
        };
        let summary = args
            .get("summary")
            .and_then(Value::as_str)
            .unwrap_or("需要用户人工确认")
            .trim()
            .to_owned();
        let recommendation = args
            .get("recommendation")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned);

        match target_type {
            "choice" => {
                match self.service.0.bus.escalate_choice_to_user(
                    target_id,
                    Some(summary.clone()),
                    recommendation.clone(),
                ) {
                    Ok(card) => {
                        let rec = HubDecisionRecord::new(
                            HubDecisionKind::Choice,
                            &card.id,
                            &card.agent_id,
                            &card.title,
                            HubDecisionStatus::Escalated,
                            json!({ "action": "escalate", "recommendation": recommendation }),
                            summary,
                            false,
                        );
                        self.service.record_decision(&rec);
                        json_out(json!({ "ok": true, "choice": card }))
                    }
                    Err(err) => ToolExecutionOutput::err(err.to_string()),
                }
            }
            "approval" => {
                let pending = self
                    .service
                    .0
                    .runtime
                    .list_pending_approvals()
                    .into_iter()
                    .find(|a| a.id == target_id);
                let Some(req) = pending else {
                    return ToolExecutionOutput::err(format!(
                        "pending approval `{target_id}` not found"
                    ));
                };
                self.service.escalate_pending_approval(
                    &req,
                    &summary,
                    recommendation.as_deref(),
                    false,
                );
                json_out(json!({ "ok": true, "approval_id": target_id, "escalated": true }))
            }
            other => ToolExecutionOutput::err(format!(
                "invalid target_type `{other}` (expected `choice` or `approval`)"
            )),
        }
    }
}

pub const REFLECTION_LOG_FILE: &str = "REFLECTION_LOG.md";
pub const REFLECTION_LOG_MAX_BYTES: usize = 32 * 1024;
pub const REFLECTION_LOG_KEEP_TAIL_BYTES: usize = 12 * 1024;
const ARCHIVE_POINTER_PREFIX: &str = "> 归档索引：";

const DEFAULT_FRICTION_LIMIT: usize = 8;
const MAX_FRICTION_LIMIT: usize = 50;
const COMPACT_FRICTION_SAMPLES_LIMIT: usize = 2;
const COMPACT_FRICTION_SAMPLE_MAX_CHARS: usize = 120;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReflectionLogRotationReport {
    pub before_bytes: usize,
    pub after_bytes: usize,
    pub archived_bytes: usize,
    pub archive_path: PathBuf,
    pub archive_rel: String,
}

fn req_str<'a>(args: &'a Value, key: &str) -> Option<&'a str> {
    args.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

fn req_bool(args: &Value, key: &str) -> Option<bool> {
    args.get(key).and_then(Value::as_bool)
}

fn parse_friction_limit(args: &Value) -> usize {
    args.get("friction_limit")
        .and_then(Value::as_u64)
        .map(|n| (n as usize).min(MAX_FRICTION_LIMIT))
        .unwrap_or(DEFAULT_FRICTION_LIMIT)
}

/// UTF-8 character-safe truncation: returns the string unchanged when it has at most
/// `max_chars` Unicode scalar values; otherwise keeps the leading `max_chars - 1`
/// characters plus `"…"` so the result is guaranteed `<= max_chars` chars.
fn truncate_utf8_chars(s: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    if s.char_indices().nth(max_chars).is_none() {
        return s.to_owned();
    }
    let mut out: String = s.chars().take(max_chars.saturating_sub(1)).collect();
    out.push('…');
    out
}

/// Slice the `devices` array for `hub_overview`: online devices only by default
/// (with the offline count returned alongside), or the full list when
/// `include_offline` is set.
fn device_overview_slice(
    devices: &[crate::devices::DeviceSummary],
    include_offline: bool,
) -> (Value, usize) {
    let online: Vec<Value> = devices
        .iter()
        .filter(|d| d.online)
        .map(|d| serde_json::to_value(d).unwrap_or(Value::Null))
        .collect();
    let offline_count = devices.len().saturating_sub(online.len());
    if include_offline {
        let all: Vec<Value> = devices
            .iter()
            .map(|d| serde_json::to_value(d).unwrap_or(Value::Null))
            .collect();
        (json!(all), offline_count)
    } else {
        (json!(online), offline_count)
    }
}

/// Compact `recent_friction` rows for `hub_overview`: returns `(items, total_count)`.
/// When `verbose_friction` is false, caps `detail.samples` arrays to at most 2 entries
/// and truncates each sample safely by UTF-8 characters to at most 120 chars.
fn compact_recent_friction(
    rows: &[FrictionEventRow],
    limit: usize,
    verbose_friction: bool,
) -> (Vec<Value>, usize) {
    let total = rows.len();
    let capped_limit = limit.min(MAX_FRICTION_LIMIT);
    let items = rows
        .iter()
        .take(capped_limit)
        .map(|row| {
            let mut val = serde_json::to_value(row).unwrap_or(Value::Null);
            if !verbose_friction {
                if let Some(samples) = val
                    .get_mut("detail")
                    .and_then(Value::as_object_mut)
                    .and_then(|d| d.get_mut("samples"))
                    .and_then(Value::as_array_mut)
                {
                    samples.truncate(COMPACT_FRICTION_SAMPLES_LIMIT);
                    for sample in samples.iter_mut() {
                        match sample {
                            Value::String(s) => {
                                *s = truncate_utf8_chars(s, COMPACT_FRICTION_SAMPLE_MAX_CHARS);
                            }
                            other => {
                                let serialized = other.to_string();
                                if serialized.char_indices().nth(COMPACT_FRICTION_SAMPLE_MAX_CHARS).is_some() {
                                    *other = Value::String(truncate_utf8_chars(
                                        &serialized,
                                        COMPACT_FRICTION_SAMPLE_MAX_CHARS,
                                    ));
                                }
                            }
                        }
                    }
                }
            }
            val
        })
        .collect();
    (items, total)
}

fn strip_archive_pointer_lines(raw: &str) -> String {
    let mut kept_lines: Vec<&str> = Vec::new();
    for line in raw.lines() {
        if line.trim_start().starts_with(ARCHIVE_POINTER_PREFIX) {
            continue;
        }
        kept_lines.push(line);
    }
    while kept_lines.last().is_some_and(|l| l.trim().is_empty()) {
        kept_lines.pop();
    }
    kept_lines.join("\n")
}

fn split_reflection_header_and_body(raw: &str) -> (String, &str) {
    for (pos, _) in raw.match_indices("\n## ") {
        let heading_start = pos + 1;
        let line_end = raw[heading_start..]
            .find('\n')
            .map(|off| heading_start + off)
            .unwrap_or(raw.len());
        let heading_line = raw[heading_start..line_end].trim();
        if heading_line.starts_with("## 复盘准则") {
            continue;
        }
        let header = strip_archive_pointer_lines(&raw[..heading_start]);
        return (header, &raw[heading_start..]);
    }
    if raw.starts_with("# ") {
        if let Some(pos) = raw.find("\n### ") {
            let start = pos + 1;
            let header = strip_archive_pointer_lines(&raw[..start]);
            return (header, &raw[start..]);
        }
        if let Some(pos) = raw.find("\n\n") {
            let start = pos + 2;
            let header = strip_archive_pointer_lines(&raw[..start]);
            return (header, &raw[start..]);
        }
        if let Some(pos) = raw.find('\n') {
            let start = pos + 1;
            let header = strip_archive_pointer_lines(&raw[..start]);
            return (header, &raw[start..]);
        }
    }
    (String::new(), raw)
}

fn pick_best_boundary(
    candidates: &[usize],
    body_len: usize,
    target: usize,
    max_tail_bytes: usize,
) -> Option<usize> {
    candidates
        .iter()
        .copied()
        .filter(|&idx| idx > 0 && idx < body_len && body_len - idx <= max_tail_bytes)
        .min_by_key(|&idx| (idx.abs_diff(target), std::cmp::Reverse(idx)))
}

fn find_reflection_split_index(
    body: &str,
    keep_tail_bytes: usize,
    max_tail_bytes: usize,
) -> Option<usize> {
    let body_len = body.len();
    if body_len <= 1 {
        return None;
    }
    let target = body_len.saturating_sub(keep_tail_bytes);
    let safe_max_tail = max_tail_bytes.max(1);

    let h2_bounds: Vec<usize> = body.match_indices("\n## ").map(|(pos, _)| pos + 1).collect();
    if let Some(idx) = pick_best_boundary(&h2_bounds, body_len, target, safe_max_tail) {
        return Some(idx);
    }

    let h3_bounds: Vec<usize> = body
        .match_indices("\n### ")
        .map(|(pos, _)| pos + 1)
        .collect();
    if let Some(idx) = pick_best_boundary(&h3_bounds, body_len, target, safe_max_tail) {
        return Some(idx);
    }

    let line_bounds: Vec<usize> = body.match_indices('\n').map(|(pos, _)| pos + 1).collect();
    if let Some(idx) = pick_best_boundary(&line_bounds, body_len, target, safe_max_tail) {
        return Some(idx);
    }

    // Fallback for a single unbroken line: split cleanly on a valid UTF-8 char boundary.
    let min_idx = body_len.saturating_sub(safe_max_tail).max(1);
    let mut idx = target.max(min_idx).min(body_len.saturating_sub(1));
    while idx < body_len && !body.is_char_boundary(idx) {
        idx += 1;
    }
    if idx == 0 || idx >= body_len {
        idx = target.max(1).min(body_len.saturating_sub(1));
        while idx > 0 && !body.is_char_boundary(idx) {
            idx -= 1;
        }
    }
    (idx > 0 && idx < body_len && body.is_char_boundary(idx)).then_some(idx)
}

/// Losslessly rotates `REFLECTION_LOG.md` when its size exceeds `max_bytes`:
/// appends older Markdown sections to sibling `archive/REFLECTION_LOG-YYYY-MM.md` first,
/// then atomically rewrites the hot file with the preserved header, an archive pointer,
/// and approximately the latest `keep_tail_bytes` of content.
pub fn rotate_reflection_log_if_needed(
    path: &Path,
    max_bytes: usize,
    keep_tail_bytes: usize,
) -> Result<Option<ReflectionLogRotationReport>, String> {
    rotate_reflection_log_if_needed_at(path, max_bytes, keep_tail_bytes, Utc::now())
}

pub(super) fn rotate_reflection_log_if_needed_at(
    path: &Path,
    max_bytes: usize,
    keep_tail_bytes: usize,
    now: DateTime<Utc>,
) -> Result<Option<ReflectionLogRotationReport>, String> {
    if max_bytes == 0 || !path.is_file() {
        return Ok(None);
    }
    let raw = std::fs::read_to_string(path)
        .map_err(|e| format!("read reflection log '{}': {e}", path.display()))?;
    let before_bytes = raw.len();
    if before_bytes <= max_bytes {
        return Ok(None);
    }

    let (clean_header, raw_body) = split_reflection_header_and_body(&raw);
    let body = if clean_header.is_empty() {
        raw_body
            .strip_prefix(ARCHIVE_POINTER_PREFIX)
            .and_then(|rest| rest.find('\n').map(|pos| &rest[pos + 1..]))
            .unwrap_or(raw_body)
            .trim_start_matches('\n')
    } else {
        raw_body.trim_start_matches('\n')
    };

    let archive_name = format!("REFLECTION_LOG-{}.md", now.format("%Y-%m"));
    let archive_rel = format!("archive/{archive_name}");
    let pointer_sample = format!(
        "{ARCHIVE_POINTER_PREFIX}较早复盘记录已无损归档至 `{archive_rel}`（最近轮转：{}；本次归档 {} bytes）。",
        now.to_rfc3339(),
        body.len(),
    );
    let prefix_overhead = if clean_header.is_empty() {
        pointer_sample.len() + 4
    } else {
        clean_header.len() + pointer_sample.len() + 6
    };
    let effective_keep = keep_tail_bytes.min(max_bytes);
    let max_tail_bytes = if max_bytes > prefix_overhead {
        max_bytes - prefix_overhead
    } else {
        effective_keep.max(1)
    };

    let Some(split_idx) = find_reflection_split_index(body, effective_keep, max_tail_bytes) else {
        return Ok(None);
    };
    let archived_part = &body[..split_idx];
    let kept_tail = &body[split_idx..];
    let archived_trimmed = archived_part.trim_end_matches('\n');
    if archived_trimmed.is_empty() {
        return Ok(None);
    }
    let archived_bytes = archived_part.len();

    let archive_dir = path
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .join("archive");
    std::fs::create_dir_all(&archive_dir)
        .map_err(|e| format!("create reflection archive dir '{}': {e}", archive_dir.display()))?;
    let archive_path = archive_dir.join(&archive_name);

    let archive_exists_nonempty = archive_path
        .metadata()
        .map(|m| m.len() > 0)
        .unwrap_or(false);
    {
        let mut f = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&archive_path)
            .map_err(|e| format!("open reflection archive '{}': {e}", archive_path.display()))?;
        if !archive_exists_nonempty {
            writeln!(
                f,
                "# 智能中枢 · 反思自省归档（REFLECTION_LOG-{}）\n",
                now.format("%Y-%m")
            )
            .map_err(|e| {
                format!(
                    "write reflection archive header '{}': {e}",
                    archive_path.display()
                )
            })?;
        } else {
            writeln!(f).map_err(|e| {
                format!(
                    "write reflection archive separator '{}': {e}",
                    archive_path.display()
                )
            })?;
        }
        writeln!(f, "{archived_trimmed}").map_err(|e| {
            format!(
                "append reflection archive '{}': {e}",
                archive_path.display()
            )
        })?;
        f.sync_all()
            .map_err(|e| format!("sync reflection archive '{}': {e}", archive_path.display()))?;
    }

    let pointer_line = format!(
        "{ARCHIVE_POINTER_PREFIX}较早复盘记录已无损归档至 `{archive_rel}`（最近轮转：{}；本次归档 {} bytes）。",
        now.to_rfc3339(),
        archived_bytes,
    );
    let kept_clean = kept_tail.trim_start_matches('\n').trim_end_matches('\n');
    let mut hot_content = String::with_capacity(prefix_overhead + kept_clean.len() + 8);
    if !clean_header.is_empty() {
        hot_content.push_str(&clean_header);
        hot_content.push_str("\n\n");
    }
    hot_content.push_str(&pointer_line);
    if !kept_clean.is_empty() {
        hot_content.push_str("\n\n");
        hot_content.push_str(kept_clean);
    }
    hot_content.push('\n');

    let tmp_path = path.with_extension("md.rotate.tmp");
    std::fs::write(&tmp_path, &hot_content)
        .map_err(|e| format!("write rotated temp file '{}': {e}", tmp_path.display()))?;
    std::fs::rename(&tmp_path, path).map_err(|e| {
        let _ = std::fs::remove_file(&tmp_path);
        format!("replace rotated reflection log '{}': {e}", path.display())
    })?;

    Ok(Some(ReflectionLogRotationReport {
        before_bytes,
        after_bytes: hot_content.len(),
        archived_bytes,
        archive_path,
        archive_rel,
    }))
}

fn maybe_rotate_reflection_log_after_mutation(workspace_root: &Path, file: &str, doc: &mut Value) {
    if file.trim() != REFLECTION_LOG_FILE {
        return;
    }
    let path = mind::mind_dir(workspace_root).join(REFLECTION_LOG_FILE);
    match rotate_reflection_log_if_needed(
        &path,
        REFLECTION_LOG_MAX_BYTES,
        REFLECTION_LOG_KEEP_TAIL_BYTES,
    ) {
        Ok(Some(report)) => {
            tracing::info!(
                before_bytes = report.before_bytes,
                after_bytes = report.after_bytes,
                archived_bytes = report.archived_bytes,
                archive = %report.archive_rel,
                "auto-rotated REFLECTION_LOG.md into archive"
            );
            if let Some(obj) = doc.as_object_mut() {
                obj.insert("size_bytes".to_owned(), json!(report.after_bytes));
                if let Ok(text) = std::fs::read_to_string(&path) {
                    obj.insert("total_lines".to_owned(), json!(text.lines().count()));
                }
                obj.insert("rotated".to_owned(), json!(true));
                obj.insert("archive_file".to_owned(), json!(report.archive_rel));
                obj.insert("archived_bytes".to_owned(), json!(report.archived_bytes));
            }
        }
        Ok(None) => {}
        Err(err) => {
            tracing::warn!(%err, "failed auto-rotating REFLECTION_LOG.md");
        }
    }
}

fn json_out(v: Value) -> ToolExecutionOutput {
    ToolExecutionOutput::ok_json(v)
}

fn def_hub_overview() -> ToolDefinition {
    ToolDefinition {
        name: "hub_overview".into(),
        description: "获取系统全局只读态势快照（中枢守护策略、待决选择与审批、专家团、插件、在线设备、Autonomy v3 自进化概览与近期摩擦事件）。默认精简：devices 仅在线设备（附 devices_online_count/devices_offline_count/devices_count 摘要），recent_friction 默认返回最近 8 条且 detail.samples 限 2 条×120 字符（附 recent_friction_total）。include_offline=true 返回全量设备；friction_limit(默认8，最大50)/verbose_friction=true 控制摩擦事件详情。".into(),
        parameters: json!({
            "type": "object",
            "properties": {
                "include_offline": { "type": "boolean", "default": false, "description": "包含离线设备（默认仅在线设备）" },
                "friction_limit": { "type": "integer", "default": 8, "minimum": 0, "maximum": 50, "description": "返回 recent_friction 条数上限（默认 8，最大 50）" },
                "verbose_friction": { "type": "boolean", "default": false, "description": "返回完整 recent_friction detail.samples（默认每条最多 2 条样本、单条 120 字符）" }
            }
        }),
    }
}

fn def_hub_manage_experts() -> ToolDefinition {
    ToolDefinition {
        name: "hub_manage_experts".into(),
        description: "统管业务智能体：list / inspect / update_config（改名称、昵称、模型、工作区、设备、plugins、trigger、owned_projects）/ open_session / retire（自动保护中枢）。".into(),
        parameters: json!({
            "type": "object",
            "properties": {
                "action": { "type": "string", "enum": ["list", "inspect", "update_config", "open_session", "retire"] },
                "agent_id": { "type": "string" },
                "name": { "type": "string" },
                "nickname": { "type": "string", "description": "全局昵称（传空字符串可清空恢复原名）" },
                "description": { "type": "string" },
                "model": { "type": "string" },
                "workspace": { "type": "string" },
                "device_id": { "type": "string" },
                "trigger": { "type": "string", "enum": ["event_only", "condition_probe", "proactive_pulse"] },
                "owned_projects": { "type": "array", "items": { "type": "string" } },
                "plugins": { "type": "array", "items": { "type": "string" } },
                "title": { "type": "string" }
            },
            "required": ["action"]
        }),
    }
}

fn def_hub_manage_plugins() -> ToolDefinition {
    ToolDefinition {
        name: "hub_manage_plugins".into(),
        description: "统管插件与市场生态：list / enable / disable / update_config / list_market / sync_market / install_plugin / install_blueprint / uninstall。".into(),
        parameters: json!({
            "type": "object",
            "properties": {
                "action": { "type": "string", "enum": ["list", "enable", "disable", "update_config", "list_market", "sync_market", "install_plugin", "install_blueprint", "uninstall"] },
                "plugin_id": { "type": "string" },
                "source_id": { "type": "string" },
                "version": { "type": "string" },
                "enabled": { "type": "boolean" },
                "values": { "type": "object" }
            },
            "required": ["action"]
        }),
    }
}

fn def_hub_strategic_mind() -> ToolDefinition {
    ToolDefinition {
        name: "hub_strategic_mind".into(),
        description: "读写智能中枢 `_ai/hub-mind/` 战略活记忆（VISION_ROADMAP.md / EXECUTION_PLAN.md / EXPLORATION_LAB.md / REFLECTION_LOG.md 等 .md 文档）及只读查阅项目路线图文档（list / read / write / append / read_project_doc）。".into(),
        parameters: json!({
            "type": "object",
            "properties": {
                "action": { "type": "string", "enum": ["list", "read", "write", "append", "read_project_doc"] },
                "file": { "type": "string", "description": "文件名，如 VISION_ROADMAP.md / EXECUTION_PLAN.md / EXPLORATION_LAB.md / REFLECTION_LOG.md；read_project_doc 时默认 ROADMAP.md" },
                "content": { "type": "string" },
                "section": { "type": "string" },
                "project_slug": { "type": "string", "description": "read_project_doc 目标项目 slug（如 astmora）" },
                "max_chars": { "type": "integer" }
            },
            "required": ["action"]
        }),
    }
}

fn def_hub_manage_schedules() -> ToolDefinition {
    ToolDefinition {
        name: "hub_manage_schedules".into(),
        description: "统管全局持久化定时调度任务（list / create / cancel，可为任意智能体或中枢自身编排延迟、绝对时间或 5 段 cron 定时任务）。".into(),
        parameters: json!({
            "type": "object",
            "properties": {
                "action": { "type": "string", "enum": ["list", "create", "cancel"] },
                "schedule_id": { "type": "string" },
                "agent_id": { "type": "string", "description": "目标智能体 ID（create 默认 intelligence-hub）" },
                "target": { "type": "string", "enum": ["main", "background"] },
                "content": { "type": "string" },
                "cron": { "type": "string" },
                "run_at": { "type": "string" },
                "delay": {
                    "type": "object",
                    "properties": {
                        "amount": { "type": "integer" },
                        "unit": { "type": "string", "enum": ["second", "minute", "hour", "day"] }
                    }
                },
                "capability": { "type": "string" },
                "include_inactive": { "type": "boolean" },
                "limit": { "type": "integer" }
            },
            "required": ["action"]
        }),
    }
}

fn def_dispatch_work() -> ToolDefinition {
    ToolDefinition {
        name: "dispatch_work".into(),
        description: "智能中枢唯一工作派发与管理入口：\
                      `action=\"run\"` 派生无状态执行 Worker（`role=\"action\"|\"research\"|\"forge\"|\"general\"`）或直派专职专家（`role=\"expert\"` + `target_agent_id`）；\
                      同项目连续接力优先传 `reuse_session_id=\"<上棒 fork_id>\"` 复用热上下文与 KV 缓存（避免冷启动重读盘与需求漂移）；\
                      互不相交子目录可传独立 `cwd`/`scope_key` 同轮并发派发；同作用域非 worktree 写任务自动加物理 `ScopeLockRegistry` 互斥锁防撞车；设 `worktree: true` 自动隔离 Git worktree、路由旗舰模型并开启独立 Diff Critic，同步返回内核 `verified_evidence` 一手证据。\
                      `action=\"status\"` 查所有活跃 Worker/锁/指令；`action=\"stop\"` 按 `work_id` 叫停并释放锁；`action=\"direct_link\"` 管理专家直连。".into(),
        parameters: json!({
            "type": "object",
            "properties": {
                "action": { "type": "string", "enum": ["run", "status", "stop", "direct_link"], "default": "run" },
                "role": { "type": "string", "enum": ["action", "research", "forge", "general", "expert"], "description": "action=动手写/跑命令, research=只读并发调研, forge=铸造技能/专家, expert=直派专职专家" },
                "goal": { "type": "string", "description": "清晰可执行的任务目标与验收标准（run 必填）" },
                "target_agent_id": { "type": "string", "description": "直派专职专家时的目标 agent_id（role=\"expert\"）" },
                "background": { "type": "boolean", "description": "false=同步等待返回实测证据（即时回复主人的短任务默认 false）；true=后台异步跑完自动回调（长研发任务默认 true，严禁再挂 schedule 轮询闹钟）" },
                "reuse_session_id": { "type": "string", "description": "可选：复用已结束的同项目 Fork 会话 ID（fork-*）继续接力，保留先前热上下文与 KV 缓存，避免重读盘和跨棒漏项" },
                "keep_open": { "type": "boolean", "description": "可选：结束后是否保留热会话供后续 reuse_session_id 热接力（中枢 API action 分支默认 true）" },
                "worktree": { "type": "boolean", "description": "改仓库源码设 true：自动隔离 Git worktree、独立作用域锁、默认升级旗舰模型并开启独立 Diff Critic" },
                "scope_key": { "type": "string", "description": "可选写作用域锁标识（非 worktree 写任务默认按 cwd 自动加锁；独立子目录/模块传不同 scope_key 可同轮真并行）" },
                "force": { "type": "boolean", "description": "是否强制接管已有写锁或重复任务" },
                "cwd": { "type": "string", "description": "Worker 起始工作目录" },
                "model": { "type": "string", "description": "可选指定模型（worktree=true 缺省自动升旗舰模型）" },
                "critic": { "type": "boolean", "description": "是否启用独立只读 Diff Critic 审查（worktree=true 默认 true）" },
                "read_only": { "type": "boolean", "description": "强制只读模式（不加写锁）" },
                "capability": { "type": "string", "description": "可选挂载能力包 ID" },
                "work_id": { "type": "string", "description": "status/stop 目标 ID（fork-*/dir_*/bg-worker-*/job_*）" },
                "reason": { "type": "string", "description": "stop 或 direct_link 原因" },
                "link_action": { "type": "string", "enum": ["open", "close", "list"], "description": "direct_link 子动作" },
                "agent_a": { "type": "string" },
                "agent_b": { "type": "string" },
                "link_id": { "type": "string" },
                "task_id": { "type": "string" }
            }
        }),
    }
}

fn def_hub_briefing() -> ToolDefinition {
    ToolDefinition {
        name: "hub_briefing".into(),
        description: "主窗口专用只读简报：一次性查看「后台（`brain-ops`）」队列与状态、活跃/近期 Context Fork 分支、最近 Squash Merge 记录与共享工作记忆、待主人拍板项及未消化回报事件。传 `include_host_health: true` 可在 <100ms 内同步返回本机 hostname/IP、核心端口健康（:8000/:11440/:11441/:8888/:11235/:8317）、Linux GPU 显存与温度、内存/负载及 Mesh 在线与出口节点实测状态，免开 shell Fork。".into(),
        parameters: json!({
            "type": "object",
            "properties": {
                "directives_limit": { "type": "integer", "description": "返回最近指令条数，默认 15" },
                "events_limit": { "type": "integer", "description": "返回待处理事件条数，默认 12" },
                "include_host_health": { "type": "boolean", "description": "是否同步探测本机主机/端口/GPU/Mesh 实时健康状态（<100ms，纯只读），本机体检或查运行状态时传 true", "default": false }
            }
        }),
    }
}

/// Fast (<100ms), strictly read-only host runtime health snapshot for `hub_briefing(include_host_health=true)`.
/// Gathers hostname, IPv4 addresses, system load/memory, Linux DRM GPU VRAM & temperature,
/// concurrent loopback HTTP probes of Astmora companion services, and live Mesh status.
async fn collect_host_health_snapshot() -> Value {
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_millis(900))
        .no_proxy()
        .build()
        .unwrap_or_else(|_| reqwest::Client::new());

    async fn probe_http(client: &reqwest::Client, url: &str) -> Value {
        let t0 = std::time::Instant::now();
        match client.get(url).send().await {
            Ok(resp) => {
                let code = resp.status().as_u16();
                let ms = t0.elapsed().as_millis() as u64;
                let body = resp.text().await.unwrap_or_default();
                let preview: String = body.chars().take(160).collect();
                json!({
                    "ok": (200..400).contains(&code),
                    "http_status": code,
                    "latency_ms": ms,
                    "url": url,
                    "preview": preview,
                })
            }
            Err(err) => json!({
                "ok": false,
                "url": url,
                "error": err.to_string(),
            }),
        }
    }

    async fn fetch_json(client: &reqwest::Client, url: &str) -> Option<Value> {
        let resp = client.get(url).send().await.ok()?;
        if !resp.status().is_success() {
            return None;
        }
        resp.json::<Value>().await.ok()
    }

    let api_base = std::env::var("ASTMORA_NEXT_BIND")
        .ok()
        .and_then(|b| b.rsplit_once(':').map(|(_, p)| p.to_owned()))
        .and_then(|p| p.parse::<u16>().ok())
        .map(|p| format!("http://127.0.0.1:{p}"))
        .unwrap_or_else(|| "http://127.0.0.1:8000".to_owned());

    let server_url = format!("{api_base}/health");
    let mesh_status_url = format!("{api_base}/api/mesh/status");
    let mesh_net_url = format!("{api_base}/api/mesh/network/status");

    let (
        sys_info,
        s_server,
        s_motor,
        s_omni,
        s_searxng,
        s_crawl4ai,
        s_router,
        mesh_st,
        mesh_net,
    ) = tokio::join!(
        tokio::task::spawn_blocking(collect_local_os_and_gpu_info),
        probe_http(&client, &server_url),
        probe_http(&client, "http://127.0.0.1:11440/health"),
        probe_http(&client, "http://127.0.0.1:11441/health"),
        probe_http(&client, "http://127.0.0.1:8888/healthz"),
        probe_http(&client, "http://127.0.0.1:11235/health"),
        probe_http(&client, "http://127.0.0.1:8317/"),
        fetch_json(&client, &mesh_status_url),
        fetch_json(&client, &mesh_net_url),
    );

    let os_gpu = sys_info.unwrap_or_else(|_| json!({}));
    let mesh_summary = match (mesh_st, mesh_net) {
        (Some(st), net_opt) => {
            let online_nodes: Vec<String> = net_opt
                .as_ref()
                .and_then(|n| n.get("available_exit_nodes"))
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter(|x| x.get("online").and_then(Value::as_bool) == Some(true))
                        .filter_map(|x| x.get("name").and_then(Value::as_str).map(ToOwned::to_owned))
                        .collect()
                })
                .unwrap_or_default();
            json!({
                "status": st["status"],
                "device_name": st["device_name"],
                "mesh_ip": st["mesh_ip"],
                "tun_interface": st["tun"]["interface_name"],
                "tun_running": st["tun"]["running"],
                "active_tunnels": st["active_tunnels"].as_array().map(|a| a.len()).unwrap_or(0),
                "effective_exit_node_name": net_opt.as_ref().and_then(|n| n.get("effective_exit_node_name")).cloned().unwrap_or(Value::Null),
                "effective_exit_node_id": net_opt.as_ref().and_then(|n| n.get("effective_exit_node_id")).cloned().unwrap_or(Value::Null),
                "mesh_ready": net_opt.as_ref().and_then(|n| n.get("mesh_ready")).cloned().unwrap_or(Value::Null),
                "online_exit_candidates": online_nodes,
            })
        }
        _ => json!({ "status": "unavailable" }),
    };

    json!({
        "local_time": chrono::Local::now().format("%Y-%m-%d %H:%M:%S %:z").to_string(),
        "host": os_gpu,
        "services": {
            "astmora_server_8000": s_server,
            "astmora_motor_11440": s_motor,
            "astmora_omni_11441": s_omni,
            "astmora_searxng_8888": s_searxng,
            "astmora_crawl4ai_11235": s_crawl4ai,
            "astmora_router_8317": s_router,
        },
        "mesh": mesh_summary,
    })
}

fn collect_local_os_and_gpu_info() -> Value {
    let hostname = std::fs::read_to_string("/etc/hostname")
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .or_else(|| {
            std::process::Command::new("hostname")
                .output()
                .ok()
                .and_then(|o| String::from_utf8(o.stdout).ok())
                .map(|s| s.trim().to_owned())
        })
        .unwrap_or_default();

    let ipv4_interfaces: Vec<String> = std::process::Command::new("ip")
        .args(["-4", "-br", "addr"])
        .output()
        .ok()
        .and_then(|o| String::from_utf8(o.stdout).ok())
        .map(|out| {
            out.lines()
                .map(str::trim)
                .filter(|l| !l.is_empty() && !l.starts_with("lo "))
                .map(ToOwned::to_owned)
                .collect()
        })
        .unwrap_or_default();

    let loadavg = std::fs::read_to_string("/proc/loadavg")
        .ok()
        .map(|s| s.split_whitespace().take(3).collect::<Vec<_>>().join(" "))
        .unwrap_or_default();

    let mut mem_total_mib: Option<u64> = None;
    let mut mem_avail_mib: Option<u64> = None;
    if let Ok(meminfo) = std::fs::read_to_string("/proc/meminfo") {
        for line in meminfo.lines() {
            if let Some(rest) = line.strip_prefix("MemTotal:") {
                if let Some(kb) = rest.split_whitespace().next().and_then(|s| s.parse::<u64>().ok()) {
                    mem_total_mib = Some(kb / 1024);
                }
            } else if let Some(rest) = line.strip_prefix("MemAvailable:") {
                if let Some(kb) = rest.split_whitespace().next().and_then(|s| s.parse::<u64>().ok()) {
                    mem_avail_mib = Some(kb / 1024);
                }
            }
        }
    }

    let mut gpus: Vec<Value> = Vec::new();
    if let Ok(entries) = std::fs::read_dir("/sys/class/drm") {
        let mut cards: Vec<String> = entries
            .flatten()
            .filter_map(|e| e.file_name().into_string().ok())
            .filter(|n| n.starts_with("card") && n[4..].chars().all(|c| c.is_ascii_digit()))
            .collect();
        cards.sort();
        for card in cards {
            let dev = PathBuf::from("/sys/class/drm").join(&card).join("device");
            let vram_used = std::fs::read_to_string(dev.join("mem_info_vram_used"))
                .ok()
                .and_then(|s| s.trim().parse::<u64>().ok());
            let vram_total = std::fs::read_to_string(dev.join("mem_info_vram_total"))
                .ok()
                .and_then(|s| s.trim().parse::<u64>().ok());
            if vram_used.is_none() && vram_total.is_none() {
                continue;
            }
            let busy_pct = std::fs::read_to_string(dev.join("gpu_busy_percent"))
                .ok()
                .and_then(|s| s.trim().parse::<u64>().ok());
            let mut temp_c: Option<i64> = None;
            if let Ok(hw) = std::fs::read_dir(dev.join("hwmon")) {
                for entry in hw.flatten() {
                    if let Ok(t) = std::fs::read_to_string(entry.path().join("temp1_input")) {
                        if let Ok(mc) = t.trim().parse::<i64>() {
                            temp_c = Some(mc / 1000);
                            break;
                        }
                    }
                }
            }
            let vram_used_mib = vram_used.map(|b| b / (1024 * 1024));
            let vram_total_mib = vram_total.map(|b| b / (1024 * 1024));
            let is_discrete = vram_total_mib.unwrap_or(0) >= 4096;
            gpus.push(json!({
                "card": card,
                "discrete": is_discrete,
                "vram_used_mib": vram_used_mib,
                "vram_total_mib": vram_total_mib,
                "gpu_busy_percent": busy_pct,
                "temp_c": temp_c,
            }));
        }
    }

    json!({
        "hostname": hostname,
        "ipv4_interfaces": ipv4_interfaces,
        "loadavg": loadavg,
        "mem_total_mib": mem_total_mib,
        "mem_available_mib": mem_avail_mib,
        "gpus": gpus,
    })
}

fn def_decision_resolve() -> ToolDefinition {
    ToolDefinition {
        name: "decision_resolve".into(),
        description: "对下级或执行脑提交的待拍板 ChoiceCard 或工具审批作出结论（遵循安全红线）。".into(),
        parameters: json!({
            "type": "object",
            "properties": {
                "target_type": { "type": "string", "enum": ["choice", "approval"] },
                "target_id": { "type": "string" },
                "decision": { "type": "string", "enum": ["allow_once", "allow_session", "deny"] },
                "selected_ids": { "type": "array", "items": { "type": "string" } },
                "custom_text": { "type": "string" },
                "rationale": { "type": "string" }
            },
            "required": ["target_type", "target_id", "rationale"]
        }),
    }
}

fn def_directive_report() -> ToolDefinition {
    ToolDefinition {
        name: "directive_report".into(),
        description: "执行脑专用：向决策主脑（MainEventInbox）提交指令完成、失败或需要主人拍板的结构化汇报。".into(),
        parameters: json!({
            "type": "object",
            "properties": {
                "directive_id": { "type": "string", "description": "可选指令 ID；省略时自动关联当前运行中的指令" },
                "status": { "type": "string", "enum": ["done", "failed", "waiting_decision"], "default": "done" },
                "summary": { "type": "string", "description": "简明扼要、基于实测结果的结论摘要" },
                "artifacts": { "type": "array", "items": { "type": "string" }, "description": "涉及产物路径、工单号或关键引用" },
                "urgent": { "type": "boolean", "description": "是否需主脑立即播报（waiting_decision 默认为 urgent）" }
            },
            "required": ["summary"]
        }),
    }
}

fn def_report_feedback() -> ToolDefinition {
    ToolDefinition {
        name: "report_feedback".into(),
        description: "向「任务」中心上报结构化 Bug/摩擦/能力缺口（自动 24h 去重限频并交后台分诊）；中枢可 `triage`（4 级分流直派专家后脑）与 `resolve`，全员可 `list`。".into(),
        parameters: json!({
            "type": "object",
            "properties": {
                "action": { "type": "string", "enum": ["report", "list", "triage", "resolve"], "default": "report" },
                "title": { "type": "string" },
                "detail": { "type": "string" },
                "category": { "type": "string", "enum": ["bug", "friction", "capability_gap", "performance", "ux", "infra", "owner_request"] },
                "severity": { "type": "string", "enum": ["p0", "p1", "p2", "p3"], "default": "p2" },
                "fingerprint": { "type": "string" },
                "project": { "type": "string" },
                "evidence": { "type": "object" },
                "feedback_id": { "type": "string" },
                "triage_level": { "type": "string", "enum": ["L1_rule", "L2_forge", "L3_ticket", "L4_owner"] },
                "assigned_agent_id": { "type": "string" },
                "dispatch_goal": { "type": "string" },
                "ticket_ref": { "type": "string" },
                "summary": { "type": "string" },
                "artifacts": { "type": "array", "items": { "type": "string" } },
                "status": { "type": "string", "enum": ["open", "triaged", "in_progress", "resolved", "dismissed"] },
                "priority": { "type": "integer" },
                "limit": { "type": "integer" }
            },
            "required": ["action"]
        }),
    }
}

fn def_hub_manage_autonomy() -> ToolDefinition {
    ToolDefinition {
        name: "hub_manage_autonomy".into(),
        description: "管理智能中枢固定执行脑策略与模型配置，或即时向运维/调度/调研/进化通道发起一次脉冲（status / update_policy / pulse_now）。".into(),
        parameters: json!({
            "type": "object",
            "properties": {
                "action": { "type": "string", "enum": ["status", "update_policy", "pulse_now"] },
                "enabled": { "type": "boolean" },
                "sensor_interval_secs": { "type": "integer" },
                "self_heal_cooldown_secs": { "type": "integer" },
                "cycle_timeout_secs": { "type": "integer" },
                "allow_self_evolution": { "type": "boolean" },
                "fixed_brain_windows": { "type": "boolean", "description": "启用常驻后台窗口（`brain-ops`）与动态记忆共享 Context Fork 分支" },
                "auto_promote_long_term": { "type": "boolean", "description": "默认关闭：允许 4c 泵在长期队列有货时自动唤醒 brain-ops 晋升 long_term 编码任务（需老板显式授权开启）" },
                "research_model": { "type": "string", "description": "research 角色 Fork 推荐模型覆盖（传空串恢复默认）" },
                "dispatch_model": { "type": "string", "description": "general 角色 Fork 推荐模型覆盖（传空串恢复默认）" },
                "action_model": { "type": "string", "description": "action 角色 Fork 推荐模型覆盖（传空串恢复默认）" },
                "forge_model": { "type": "string", "description": "forge 角色 Fork 推荐模型覆盖（传空串恢复默认）" },
                "ops_model": { "type": "string", "description": "后台 (`brain-ops`) 专用模型覆盖（传空串恢复默认）" },
                "brain_max_hot_entries": { "type": "integer", "description": "固定执行脑热记忆滑窗上限条目数（默认 12，范围 8..=80）" },
                "max_dirty_files_before_freeze": { "type": "integer", "description": "项目工作树脏文件触发告警阈值，默认 50，0 表示禁用" },
                "mode": { "type": "string", "enum": ["ops", "dispatch", "research", "evolve", "self_heal", "tactical_plan", "self_reflect", "strategic_explore"] },
                "force": { "type": "boolean" },
                "wait": { "type": "boolean" },
                "reason": { "type": "string" }
            },
            "required": ["action"]
        }),
    }
}

fn def_hub_decide_choice() -> ToolDefinition {
    ToolDefinition {
        name: "hub_decide_choice".into(),
        description: "作为平衡守门人代用户回答业务智能体发起的低风险交互选择（ChoiceCard）。"
            .into(),
        parameters: json!({
            "type": "object",
            "properties": {
                "choice_id": { "type": "string" },
                "selected_ids": { "type": "array", "items": { "type": "string" } },
                "custom_text": { "type": "string" },
                "rationale": { "type": "string" }
            },
            "required": ["choice_id", "rationale"]
        }),
    }
}

fn def_hub_decide_approval() -> ToolDefinition {
    ToolDefinition {
        name: "hub_decide_approval".into(),
        description: "在安全红线内对拦截的低/中风险审批给出临时结论（allow_once / allow_session / deny）；严禁 allow_project、自批、凭证、Critical 与群外审批。".into(),
        parameters: json!({
            "type": "object",
            "properties": {
                "approval_id": { "type": "string" },
                "decision": { "type": "string", "enum": ["allow_once", "allow_session", "deny"] },
                "rationale": { "type": "string" }
            },
            "required": ["approval_id", "decision", "rationale"]
        }),
    }
}

    fn def_hub_escalate_to_user() -> ToolDefinition {
    ToolDefinition {
        name: "hub_escalate_to_user".into(),
        description:
            "将中枢守护无法或不应代决的 Choice 或 Approval 附带摘要与建议正式升级推送给用户决策。"
                .into(),
        parameters: json!({
            "type": "object",
            "properties": {
                "target_type": { "type": "string", "enum": ["choice", "approval"] },
                "target_id": { "type": "string" },
                "summary": { "type": "string" },
                "recommendation": { "type": "string" }
            },
            "required": ["target_type", "target_id", "summary"]
        }),
    }
}

#[cfg(test)]
mod overview_payload_tests {
    use super::*;
    use crate::devices::DeviceSummary;

    fn device(id: &str, online: bool) -> DeviceSummary {
        DeviceSummary {
            id: id.into(),
            client_type: "desktop".into(),
            kind: "desktop".into(),
            name: format!("device-{id}"),
            device_address: "127.0.0.1".into(),
            online,
            connections: if online { 1 } else { 0 },
            hands: false,
            control: false,
            full_disk: false,
            os: None,
            workspace: None,
            acp_agents: Vec::new(),
            mesh_node_id: None,
            last_seen: "2026-12-08T00:00:00Z".into(),
            created_at: "2026-12-01T00:00:00Z".into(),
        }
    }

    #[test]
    fn overview_devices_default_online_only_with_counts() {
        let devices = vec![device("a", true), device("b", false), device("c", true)];
        let (sliced, offline_count) = device_overview_slice(&devices, false);
        let arr = sliced.as_array().unwrap();
        assert_eq!(arr.len(), 2, "default keeps only online devices");
        assert_eq!(offline_count, 1);
        assert!(arr
            .iter()
            .all(|d| d["online"] == Value::Bool(true)));
    }

    #[test]
    fn overview_devices_include_offline_returns_all() {
        let devices = vec![device("a", true), device("b", false)];
        let (sliced, offline_count) = device_overview_slice(&devices, true);
        let arr = sliced.as_array().unwrap();
        assert_eq!(arr.len(), 2, "include_offline=true returns full list");
        assert_eq!(offline_count, 1);
    }

    fn friction_row(id: i64, sample_count: usize, sample_body: &str) -> FrictionEventRow {
        let samples: Vec<String> = (0..sample_count)
            .map(|i| format!("样本{i}：{sample_body}"))
            .collect();
        FrictionEventRow {
            id,
            agent_id: "intelligence-hub".into(),
            session_id: "brain-ops".into(),
            turn_span_id: format!("span-{id}"),
            kind: "cold_discovery_tax".into(),
            severity: "medium".into(),
            count: sample_count as i64,
            detail: json!({
                "discovery_bash_calls": sample_count,
                "samples": samples,
            }),
            created_at: "2026-12-09T01:00:00Z".into(),
        }
    }

    #[test]
    fn compact_recent_friction_applies_limits_and_utf8_sample_truncation() {
        assert_eq!(parse_friction_limit(&json!({})), DEFAULT_FRICTION_LIMIT);
        assert_eq!(parse_friction_limit(&json!({ "friction_limit": 3 })), 3);
        assert_eq!(
            parse_friction_limit(&json!({ "friction_limit": 200 })),
            MAX_FRICTION_LIMIT
        );
        assert_eq!(parse_friction_limit(&json!({ "friction_limit": 0 })), 0);

        let long_sample = "反复探查数据库表结构与日志路径".repeat(15); // 210 chars > 120
        let rows: Vec<FrictionEventRow> = (1..=15)
            .map(|i| friction_row(i, 4, &long_sample))
            .collect();

        // Default compact mode: 8 items, max 2 samples, each <= 120 UTF-8 chars
        let (compact_items, total) =
            compact_recent_friction(&rows, DEFAULT_FRICTION_LIMIT, false);
        assert_eq!(total, 15);
        assert_eq!(compact_items.len(), 8);
        for item in &compact_items {
            let samples = item["detail"]["samples"].as_array().unwrap();
            assert_eq!(samples.len(), COMPACT_FRICTION_SAMPLES_LIMIT);
            for s in samples {
                let text = s.as_str().unwrap();
                assert!(
                    text.chars().count() <= COMPACT_FRICTION_SAMPLE_MAX_CHARS,
                    "sample exceeded 120 chars: {}",
                    text.chars().count()
                );
                assert!(text.ends_with('…'));
            }
        }

        // verbose_friction=true with custom friction_limit keeps full samples
        let (verbose_items, verbose_total) = compact_recent_friction(&rows, 12, true);
        assert_eq!(verbose_total, 15);
        assert_eq!(verbose_items.len(), 12);
        let first_samples = verbose_items[0]["detail"]["samples"].as_array().unwrap();
        assert_eq!(first_samples.len(), 4);
        assert_eq!(
            first_samples[0].as_str().unwrap(),
            format!("样本0：{long_sample}")
        );
    }

    #[test]
    fn def_hub_overview_schema_includes_new_compaction_parameters() {
        let def = def_hub_overview();
        let props = def.parameters["properties"].as_object().unwrap();
        assert!(props.contains_key("include_offline"));
        assert!(!props.contains_key("verbose_triad"));
        assert!(props.contains_key("friction_limit"));
        assert!(props.contains_key("verbose_friction"));
    }
}

#[cfg(test)]
mod reflection_log_rotation_tests {
    use super::*;
    use chrono::TimeZone;
    use tempfile::tempdir;

    fn sample_reflection_header() -> String {
        "# 智能中枢 · 反思自省与自我迭代账本（REFLECTION_LOG）\n\n\
         > 定位：中枢对自身代决准确率、超时归因、工具摩擦、自进化效果与自我改进动作的持续复盘。\n\n\
         ## 复盘准则\n\
         1. 每次后台分诊超时、误判或升级延迟，必须追查根因并提出具体改进措施；\n\
         2. 发现系统级缺陷时立即向对应项目提报结构化 Bug 任务或调整策略参数；\n\
         3. 提炼可复用的判断偏好写入热记忆，并将需要内核自进化的洞见同步写入进化上下文。\n"
            .to_owned()
    }

    #[test]
    fn rotate_reflection_log_auto_archives_losslessly_and_is_idempotent() {
        let dir = tempdir().unwrap();
        let mind_root = mind::mind_dir(dir.path());
        std::fs::create_dir_all(&mind_root).unwrap();
        let log_path = mind_root.join(REFLECTION_LOG_FILE);

        let mut content = sample_reflection_header();
        let mut markers = Vec::new();
        for i in 1..=24 {
            let marker = format!("UNIQUE_ENTRY_MARKER_{i:02}_中文复盘摘要");
            markers.push(marker.clone());
            content.push_str(&format!(
                "\n## 2026-12-08 {:02}:00Z · self_heal（第 {i} 轮）\n\
                 - 唯一标记：{marker}\n\
                 - 详细内容：{}\n",
                i % 24,
                "排查熔断、摩擦事件与泳道状态的完整中文取证记录。".repeat(35),
            ));
        }
        assert!(
            content.len() > REFLECTION_LOG_MAX_BYTES,
            "fixture must exceed 32 KB threshold, got {}",
            content.len()
        );
        std::fs::write(&log_path, &content).unwrap();

        let fixed_now = Utc.with_ymd_and_hms(2026, 12, 9, 1, 45, 0).unwrap();
        let report = rotate_reflection_log_if_needed_at(
            &log_path,
            REFLECTION_LOG_MAX_BYTES,
            REFLECTION_LOG_KEEP_TAIL_BYTES,
            fixed_now,
        )
        .unwrap()
        .expect("oversized REFLECTION_LOG.md must rotate");

        assert!(report.before_bytes > REFLECTION_LOG_MAX_BYTES);
        assert!(
            report.after_bytes <= REFLECTION_LOG_MAX_BYTES,
            "hot file after rotation must be <= max_bytes, got {}",
            report.after_bytes
        );
        assert_eq!(report.archive_rel, "archive/REFLECTION_LOG-2026-12.md");
        assert!(report.archive_path.is_file());

        let hot = std::fs::read_to_string(&log_path).unwrap();
        let archived = std::fs::read_to_string(&report.archive_path).unwrap();

        // Top header and archive pointer preserved
        assert!(hot.contains("# 智能中枢 · 反思自省与自我迭代账本"));
        assert!(hot.contains("## 复盘准则"));
        assert!(hot.contains("archive/REFLECTION_LOG-2026-12.md"));
        assert_eq!(hot.matches(ARCHIVE_POINTER_PREFIX).count(), 1);

        // Zero data loss: every single section marker exists in archive or hot (partitioned)
        let mut in_archive = 0usize;
        let mut in_hot = 0usize;
        for marker in &markers {
            let a = archived.contains(marker);
            let h = hot.contains(marker);
            assert!(
                a ^ h,
                "marker {marker} must appear in exactly one of archive({a}) or hot({h})"
            );
            if a {
                in_archive += 1;
            } else {
                in_hot += 1;
            }
        }
        assert!(in_archive > 0 && in_hot > 0);
        // Latest entry stays in hot file; oldest entry moved to archive
        assert!(archived.contains(&markers[0]));
        assert!(hot.contains(markers.last().unwrap()));

        // Idempotency: immediate second rotation is a no-op
        let second = rotate_reflection_log_if_needed_at(
            &log_path,
            REFLECTION_LOG_MAX_BYTES,
            REFLECTION_LOG_KEEP_TAIL_BYTES,
            fixed_now,
        )
        .unwrap();
        assert!(second.is_none(), "second rotation under threshold must be no-op");

        // Growing past threshold again appends to archive without duplicating pointer or losing prior archive
        let mut grown = hot;
        let mut extra_markers = Vec::new();
        for i in 25..=44 {
            let marker = format!("SECOND_WAVE_MARKER_{i:02}_二轮中文记录");
            extra_markers.push(marker.clone());
            grown.push_str(&format!(
                "\n## 2026-12-09 {:02}:10Z · self_reflect（第 {i} 轮）\n\
                 - 唯一标记：{marker}\n\
                 - 详细内容：{}\n",
                i % 24,
                "二轮复盘记录验证多次滚动归档的幂等与零丢失。".repeat(35),
            ));
        }
        std::fs::write(&log_path, &grown).unwrap();
        let third = rotate_reflection_log_if_needed_at(
            &log_path,
            REFLECTION_LOG_MAX_BYTES,
            REFLECTION_LOG_KEEP_TAIL_BYTES,
            fixed_now,
        )
        .unwrap()
        .expect("second overflow must rotate");
        assert!(third.after_bytes <= REFLECTION_LOG_MAX_BYTES);

        let hot2 = std::fs::read_to_string(&log_path).unwrap();
        let archived2 = std::fs::read_to_string(&third.archive_path).unwrap();
        assert_eq!(
            hot2.matches(ARCHIVE_POINTER_PREFIX).count(),
            1,
            "pointer line must not duplicate across rotations"
        );
        assert!(
            !archived2.contains(ARCHIVE_POINTER_PREFIX),
            "archive pointer must not leak into archive file"
        );
        for marker in markers.iter().chain(extra_markers.iter()) {
            assert!(
                archived2.contains(marker) ^ hot2.contains(marker),
                "marker {marker} lost or duplicated after second rotation"
            );
        }
    }

    #[test]
    fn rotate_reflection_log_handles_utf8_h3_and_single_line_fallbacks() {
        let dir = tempdir().unwrap();
        let fixed_now = Utc.with_ymd_and_hms(2026, 12, 9, 2, 0, 0).unwrap();

        // 1. Only ### subsections, no ## headings
        let h3_path = dir.path().join("REFLECTION_LOG.md");
        let mut h3_content = "# 日志标题\n".to_owned();
        for i in 1..=10 {
            h3_content.push_str(&format!(
                "\n### 小节 {i}（中文子标题）\n{}\n",
                "子节正文内容".repeat(40)
            ));
        }
        std::fs::write(&h3_path, &h3_content).unwrap();
        let rep = rotate_reflection_log_if_needed_at(&h3_path, 2048, 800, fixed_now)
            .unwrap()
            .expect("h3-only log must rotate");
        let h3_hot = std::fs::read_to_string(&h3_path).unwrap();
        let h3_arch = std::fs::read_to_string(&rep.archive_path).unwrap();
        assert!(h3_hot.len() <= 2048);
        assert!(h3_arch.contains("### 小节 1（中文子标题）"));
        assert!(h3_hot.contains("### 小节 10（中文子标题）"));

        // 2. Single unbroken multi-byte UTF-8 line (no newlines at all)
        let dir2 = tempdir().unwrap();
        let single_path = dir2.path().join("REFLECTION_LOG.md");
        let single_line = "中枢自愈稳态验证中文字符".repeat(200); // 7200 bytes, 0 newlines
        std::fs::write(&single_path, &single_line).unwrap();
        let rep2 = rotate_reflection_log_if_needed_at(&single_path, 2048, 600, fixed_now)
            .unwrap()
            .expect("single-line utf8 log must rotate safely without panicking");
        assert!(rep2.after_bytes <= 2048);
        let hot_line = std::fs::read_to_string(&single_path).unwrap();
        let arch_line = std::fs::read_to_string(&rep2.archive_path).unwrap();
        let kept_payload = hot_line.lines().last().unwrap();
        let arch_payload = arch_line.lines().last().unwrap();
        assert_eq!(
            format!("{arch_payload}{kept_payload}"),
            single_line,
            "single-line UTF-8 split must be byte-exact and lossless"
        );
    }

    #[test]
    fn mutation_hook_rotates_reflection_log_and_leaves_other_mind_files_untouched() {
        let dir = tempdir().unwrap();
        let _ = mind::ensure_mind_bootstrapped(dir.path()).unwrap();

        let huge_section = format!(
            "## 2026-12-09 01:50Z · self_heal\n- {}\n\n## 2026-12-09 01:55Z · self_heal\n- 尾段保留内容\n",
            "长反思记录正文".repeat(2500)
        );
        let mut refl_doc = mind::append_mind_file(dir.path(), REFLECTION_LOG_FILE, &huge_section).unwrap();
        maybe_rotate_reflection_log_after_mutation(dir.path(), REFLECTION_LOG_FILE, &mut refl_doc);
        assert_eq!(refl_doc["rotated"], Value::Bool(true));
        assert!(refl_doc["size_bytes"].as_u64().unwrap() as usize <= REFLECTION_LOG_MAX_BYTES);

        let mut plan_doc = mind::append_mind_file(dir.path(), "EXECUTION_PLAN.md", &huge_section).unwrap();
        maybe_rotate_reflection_log_after_mutation(dir.path(), "EXECUTION_PLAN.md", &mut plan_doc);
        assert!(plan_doc.get("rotated").is_none());
    }

    #[test]
    fn every_hub_control_tool_declares_an_explicit_hub_tool_scope_without_general_leak() {
        let defs = vec![
            def_dispatch_work(),
            def_hub_briefing(),
            def_decision_resolve(),
            def_directive_report(),
            def_report_feedback(),
            def_hub_overview(),
            def_hub_manage_experts(),
            def_hub_manage_plugins(),
            def_hub_strategic_mind(),
            def_hub_manage_schedules(),
            def_hub_manage_autonomy(),
            def_hub_decide_choice(),
            def_hub_decide_approval(),
            def_hub_escalate_to_user(),
        ];
        for def in defs {
            let scope = hub_control_tool_scope(&def.name)
                .unwrap_or_else(|| panic!("hub_control tool `{}` missing hub_tool_scope", def.name));
            assert!(
                !scope.contains(HubToolScope::FORK_GENERAL),
                "control-plane tool `{}` must never opt into FORK_GENERAL",
                def.name
            );
        }
        assert!(hub_control_tool_scope("dispatch_work")
            .unwrap()
            .contains(HubToolScope::MAIN_DECISION | HubToolScope::OPS_BRAIN));
        assert_eq!(
            hub_control_tool_scope("brain_dispatch"),
            None,
            "legacy brain_dispatch must be completely removed"
        );
        let dispatch_def = def_dispatch_work();
        assert!(
            dispatch_def
                .parameters
                .get("properties")
                .and_then(|p| p.get("reuse_session_id"))
                .is_some(),
            "dispatch_work schema must expose `reuse_session_id` for warm baton continuation"
        );
    }
}
