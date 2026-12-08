use std::{path::PathBuf, process::Command};

use async_trait::async_trait;
use serde_json::{json, Value};

use astmora_core::{
    domain::{parse_evolve_target_id, AgentConfig, SessionKind, REVIEW_SESSION_ID},
    llm::ToolDefinition,
    runtime::{ToolContext, ToolExecutionOutput, ToolProvider, ToolSafetyClass},
};

use super::{
    lessons::TriadRole,
    plugin_release::{
        patch_plugin_staging_file, prepare_plugin_staging, verify_plugin_staging,
        write_plugin_staging_file,
    },
    worktree::{apply_worktree_patch, prepare_worktree, run_worktree_test},
    BuildSubmission, BuildUpstreamReject, GuardDecision, ProposalDraft, TriadService,
    VerifyDecision, TRIAD_TOOL_PROVIDER_ID,
};

pub(super) struct TriadToolProvider {
    pub service: TriadService,
}

#[async_trait]
impl ToolProvider for TriadToolProvider {
    fn id(&self) -> &str {
        TRIAD_TOOL_PROVIDER_ID
    }

    fn tools_for_session(&self, agent: &AgentConfig, kind: SessionKind) -> Vec<ToolDefinition> {
        self.tools_for_session_with_id(agent, kind, REVIEW_SESSION_ID)
    }

    fn tools_for_session_with_id(
        &self,
        agent: &AgentConfig,
        kind: SessionKind,
        session_id: &str,
    ) -> Vec<ToolDefinition> {
        if kind != SessionKind::Review {
            return Vec::new();
        }
        match TriadRole::from_agent_and_session(&agent.id, session_id) {
            Some(TriadRole::Guardian) => vec![
                def_triad_git_inspect(),
                def_triad_guard_vote(),
                def_update_role_lesson(),
            ],
            Some(TriadRole::Builder) => vec![
                def_triad_git_inspect(),
                def_triad_worktree_prepare(),
                def_triad_worktree_patch(),
                def_triad_worktree_test(),
                def_triad_plugin_prepare(),
                def_triad_plugin_write(),
                def_triad_plugin_patch(),
                def_triad_plugin_verify(),
                def_triad_build_submit(),
                def_triad_build_reject_upstream(),
                def_update_role_lesson(),
            ],
            Some(TriadRole::Reviewer) => vec![
                def_triad_git_inspect(),
                def_triad_propose(),
                def_triad_verify_submit(),
                def_update_role_lesson(),
            ],
            None => Vec::new(),
        }
    }

    fn classify_safety(&self, name: &str, _arguments: &Value) -> ToolSafetyClass {
        if name == "triad_git_inspect" {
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
            "triad_git_inspect"
                | "triad_propose"
                | "triad_guard_vote"
                | "triad_worktree_prepare"
                | "triad_worktree_patch"
                | "triad_worktree_test"
                | "triad_plugin_prepare"
                | "triad_plugin_write"
                | "triad_plugin_patch"
                | "triad_plugin_verify"
                | "triad_build_submit"
                | "triad_build_reject_upstream"
                | "triad_verify_submit"
                | "update_role_lesson"
        );
        if !handled {
            return None;
        }
        if ctx.session_kind != SessionKind::Review {
            return Some(ToolExecutionOutput::err(
                "triad governance tools are restricted strictly to SessionKind::Review windows",
            ));
        }
        let Some(caller_role) = TriadRole::from_agent_and_session(&ctx.agent.id, &ctx.session_id)
        else {
            return Some(ToolExecutionOutput::err(format!(
                "unrecognized triad caller `{}` / session `{}`",
                ctx.agent.id, ctx.session_id
            )));
        };

        let out = match name {
            "triad_git_inspect" => {
                let action = arguments
                    .get("action")
                    .and_then(Value::as_str)
                    .unwrap_or("status");
                let target = arguments.get("target").and_then(Value::as_str);
                let max_lines = arguments
                    .get("max_lines")
                    .and_then(Value::as_u64)
                    .unwrap_or(160) as usize;
                let target_agent = self.target_agent(ctx);
                let cwd = resolve_agent_repo_dir(
                    &self.service.workspace_root,
                    &target_agent,
                    &ctx.base_cwd,
                );
                run_readonly_git(&cwd, action, target, max_lines)
            }
            "update_role_lesson" => self.exec_update_role_lesson(ctx, caller_role, arguments),
            "triad_propose" => {
                if caller_role != TriadRole::Reviewer {
                    ToolExecutionOutput::err("triad_propose may only be called by 审校 (review)")
                } else {
                    self.exec_triad_propose(ctx, arguments)
                }
            }
            "triad_guard_vote" => {
                if caller_role != TriadRole::Guardian {
                    ToolExecutionOutput::err(
                        "triad_guard_vote may only be called by 守门 (guardian)",
                    )
                } else {
                    self.exec_triad_guard_vote(ctx, arguments)
                }
            }
            "triad_worktree_prepare" => {
                if caller_role != TriadRole::Builder {
                    ToolExecutionOutput::err(
                        "triad_worktree_prepare may only be called by 实作 (builder)",
                    )
                } else {
                    self.exec_worktree_prepare(ctx)
                }
            }
            "triad_worktree_patch" => {
                if caller_role != TriadRole::Builder {
                    ToolExecutionOutput::err(
                        "triad_worktree_patch may only be called by 实作 (builder)",
                    )
                } else {
                    self.exec_worktree_patch(ctx, arguments)
                }
            }
            "triad_worktree_test" => {
                if caller_role != TriadRole::Builder {
                    ToolExecutionOutput::err(
                        "triad_worktree_test may only be called by 实作 (builder)",
                    )
                } else {
                    self.exec_worktree_test(ctx, arguments).await
                }
            }
            "triad_plugin_prepare" => {
                if caller_role != TriadRole::Builder {
                    ToolExecutionOutput::err(
                        "triad_plugin_prepare may only be called by 实作 (builder)",
                    )
                } else {
                    self.exec_plugin_prepare(ctx, arguments)
                }
            }
            "triad_plugin_write" => {
                if caller_role != TriadRole::Builder {
                    ToolExecutionOutput::err(
                        "triad_plugin_write may only be called by 实作 (builder)",
                    )
                } else {
                    self.exec_plugin_write(ctx, arguments)
                }
            }
            "triad_plugin_patch" => {
                if caller_role != TriadRole::Builder {
                    ToolExecutionOutput::err(
                        "triad_plugin_patch may only be called by 实作 (builder)",
                    )
                } else {
                    self.exec_plugin_patch(ctx, arguments)
                }
            }
            "triad_plugin_verify" => {
                if caller_role != TriadRole::Builder {
                    ToolExecutionOutput::err(
                        "triad_plugin_verify may only be called by 实作 (builder)",
                    )
                } else {
                    self.exec_plugin_verify(ctx, arguments).await
                }
            }
            "triad_build_submit" => {
                if caller_role != TriadRole::Builder {
                    ToolExecutionOutput::err(
                        "triad_build_submit may only be called by 实作 (builder)",
                    )
                } else {
                    self.exec_build_submit(ctx, arguments)
                }
            }
            "triad_build_reject_upstream" => {
                if caller_role != TriadRole::Builder {
                    ToolExecutionOutput::err(
                        "triad_build_reject_upstream may only be called by 实作 (builder)",
                    )
                } else {
                    self.exec_build_reject_upstream(ctx, arguments)
                }
            }
            "triad_verify_submit" => {
                if caller_role != TriadRole::Reviewer {
                    ToolExecutionOutput::err(
                        "triad_verify_submit may only be called by 审校 (review)",
                    )
                } else {
                    self.exec_verify_submit(ctx, arguments)
                }
            }
            _ => unreachable!(),
        };
        Some(out)
    }
}

impl TriadToolProvider {
    fn target_agent_id<'a>(&self, ctx: &'a ToolContext) -> &'a str {
        parse_evolve_target_id(&ctx.session_id).unwrap_or(ctx.agent.id.as_str())
    }

    fn target_agent(&self, ctx: &ToolContext) -> AgentConfig {
        let tid = self.target_agent_id(ctx);
        if tid == ctx.agent.id {
            return ctx.agent.clone();
        }
        self.service
            .runtime
            .agents()
            .get(tid)
            .unwrap_or_else(|_| ctx.agent.clone())
    }

    fn exec_update_role_lesson(
        &self,
        ctx: &ToolContext,
        caller_role: TriadRole,
        args: &Value,
    ) -> ToolExecutionOutput {
        let op = args.get("op").and_then(Value::as_str).unwrap_or("");
        let rule_id = args.get("rule_id").and_then(Value::as_str);
        let merge_with_id = args.get("merge_with_id").and_then(Value::as_str);
        let text = args.get("text").and_then(Value::as_str);
        let reason = args
            .get("reason")
            .and_then(Value::as_str)
            .unwrap_or("upstream self-reflection");

        let target_id = self.target_agent_id(ctx);
        let source_run = {
            let guard = self
                .service
                .active_runs
                .lock()
                .expect("active_runs poisoned");
            guard
                .get(target_id)
                .map(|r| r.run_id.clone())
                .unwrap_or_default()
        };

        match self.service.lessons.mutate(
            target_id,
            caller_role,
            op,
            rule_id,
            merge_with_id,
            text,
            reason,
            &source_run,
        ) {
            Ok(res) => {
                let mut guard = self
                    .service
                    .active_runs
                    .lock()
                    .expect("active_runs poisoned");
                if let Some(active) = guard.get_mut(target_id) {
                    active.lesson_updated_in_step = true;
                    active.last_lesson_mutation = Some(format!(
                        "{}:{} ({}/{})",
                        res.role, res.op, res.active_count, res.max_cap
                    ));
                }
                ToolExecutionOutput::ok_json(json!({
                    "ok": true,
                    "role": res.role,
                    "op": res.op,
                    "snapshot_id": res.snapshot_id,
                    "active_count": res.active_count,
                    "max_cap": res.max_cap,
                    "lessons": res.lessons,
                }))
            }
            Err(e) => ToolExecutionOutput::err(e),
        }
    }

    fn exec_triad_propose(&self, ctx: &ToolContext, args: &Value) -> ToolExecutionOutput {
        let action = args
            .get("action")
            .and_then(Value::as_str)
            .unwrap_or("propose")
            .trim()
            .to_ascii_lowercase();
        if !matches!(action.as_str(), "propose" | "noop" | "drop") {
            return ToolExecutionOutput::err(
                "triad_propose.action must be one of: propose | noop | drop",
            );
        }

        let mut guard = self
            .service
            .active_runs
            .lock()
            .expect("active_runs poisoned");
        let Some(active) = guard.get_mut(self.target_agent_id(ctx)) else {
            return ToolExecutionOutput::err("no active triad baton run for this agent");
        };
        if active.require_reflection && !active.lesson_updated_in_step && action != "noop" {
            return ToolExecutionOutput::err(
                "upstream fault reflection required first: call `update_role_lesson` to revise or merge your reviewer role lesson based on Guardian's feedback before calling `triad_propose`",
            );
        }

        if action == "noop" || action == "drop" {
            let reason = args
                .get("summary")
                .or_else(|| args.get("rationale"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_owned();
            active.proposal_action = Some(action.clone());
            active.proposal = Some(ProposalDraft {
                kind: "none".to_owned(),
                title: String::new(),
                topic_key: String::new(),
                summary: reason.clone(),
                rationale: reason,
                target_paths: Vec::new(),
                draft_content: String::new(),
                trigger: String::new(),
                tags: Vec::new(),
                plugin_id: None,
                plugin_mode: None,
            });
            return ToolExecutionOutput::ok_json(json!({
                "ok": true,
                "action": action,
                "run_id": active.run_id,
            }));
        }

        let kind = args
            .get("kind")
            .and_then(Value::as_str)
            .unwrap_or("sop")
            .trim()
            .to_ascii_lowercase();
        if !matches!(
            kind.as_str(),
            "sop" | "memory" | "project_patch" | "plugin_evolve" | "platform_issue"
        ) {
            return ToolExecutionOutput::err(
                "triad_propose.kind must be one of: sop | memory | project_patch | plugin_evolve | platform_issue",
            );
        }
        let title = args
            .get("title")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_owned();
        let summary = args
            .get("summary")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_owned();
        let rationale = args
            .get("rationale")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_owned();
        let draft_content = args
            .get("draft_content")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_owned();
        let trigger = args
            .get("trigger")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_owned();
        if title.is_empty() || summary.is_empty() {
            return ToolExecutionOutput::err(
                "triad_propose(propose) requires non-empty `title` and `summary`",
            );
        }
        let topic_key = args
            .get("topic_key")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .unwrap_or_else(|| super::normalize_topic_key(&kind, &title));
        let target_paths = parse_string_vec(args.get("target_paths"));
        let tags = parse_string_vec(args.get("tags"));
        let plugin_id = args
            .get("plugin_id")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned);
        let plugin_mode = args
            .get("plugin_mode")
            .and_then(Value::as_str)
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|s| matches!(s.as_str(), "improve" | "create"));
        if kind == "plugin_evolve" && plugin_id.is_none() {
            return ToolExecutionOutput::err(
                "triad_propose(kind='plugin_evolve') requires non-empty `plugin_id` (and optional `plugin_mode`: improve | create)",
            );
        }

        active.proposal_action = Some("propose".to_owned());
        active.proposal = Some(ProposalDraft {
            kind: kind.clone(),
            title: title.clone(),
            topic_key: topic_key.clone(),
            summary,
            rationale,
            target_paths,
            draft_content,
            trigger,
            tags,
            plugin_id,
            plugin_mode,
        });
        ToolExecutionOutput::ok_json(json!({
            "ok": true,
            "action": "propose",
            "run_id": active.run_id,
            "kind": kind,
            "topic_key": topic_key,
            "title": title,
            "next_holder": "guardian",
        }))
    }

    fn exec_triad_guard_vote(&self, ctx: &ToolContext, args: &Value) -> ToolExecutionOutput {
        let decision = args
            .get("decision")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase();
        if !matches!(decision.as_str(), "approve" | "reject_to_a") {
            return ToolExecutionOutput::err(
                "triad_guard_vote.decision must be `approve` or `reject_to_a`",
            );
        }
        let reason = args
            .get("reason")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_owned();
        let upstream_fault = args
            .get("upstream_fault")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_owned();
        let required_changes = args
            .get("required_changes")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_owned();
        if reason.is_empty() {
            return ToolExecutionOutput::err("triad_guard_vote requires non-empty `reason`");
        }
        if decision == "reject_to_a" && upstream_fault.is_empty() {
            return ToolExecutionOutput::err(
                "triad_guard_vote(reject_to_a) requires non-empty `upstream_fault` explaining what upstream Reviewer (A) got wrong",
            );
        }

        let mut guard = self
            .service
            .active_runs
            .lock()
            .expect("active_runs poisoned");
        let Some(active) = guard.get_mut(self.target_agent_id(ctx)) else {
            return ToolExecutionOutput::err("no active triad baton run for this agent");
        };
        active.guard_decision = Some(GuardDecision {
            decision: decision.clone(),
            reason,
            upstream_fault,
            required_changes,
        });
        ToolExecutionOutput::ok_json(json!({
            "ok": true,
            "run_id": active.run_id,
            "decision": decision,
        }))
    }

    fn exec_worktree_prepare(&self, ctx: &ToolContext) -> ToolExecutionOutput {
        let target_id = self.target_agent_id(ctx);
        let run_id = {
            let guard = self
                .service
                .active_runs
                .lock()
                .expect("active_runs poisoned");
            let Some(active) = guard.get(target_id) else {
                return ToolExecutionOutput::err("no active triad baton run for this agent");
            };
            if let Some(ref existing) = active.worktree {
                return ToolExecutionOutput::ok_json(json!({
                    "ok": true,
                    "reused": true,
                    "worktree": existing,
                }));
            }
            active.run_id.clone()
        };

        let target_agent = self.target_agent(ctx);
        let repo_dir =
            resolve_agent_repo_dir(&self.service.workspace_root, &target_agent, &ctx.base_cwd);
        match prepare_worktree(&self.service.worktree_root, &repo_dir, target_id, &run_id) {
            Ok(handle) => {
                let mut guard = self
                    .service
                    .active_runs
                    .lock()
                    .expect("active_runs poisoned");
                if let Some(active) = guard.get_mut(target_id) {
                    active.worktree = Some(handle.clone());
                }
                ToolExecutionOutput::ok_json(json!({
                    "ok": true,
                    "reused": false,
                    "worktree": handle,
                }))
            }
            Err(e) => ToolExecutionOutput::err(e),
        }
    }

    fn exec_worktree_patch(&self, ctx: &ToolContext, args: &Value) -> ToolExecutionOutput {
        let target_id = self.target_agent_id(ctx);
        let wt_dir = {
            let guard = self
                .service
                .active_runs
                .lock()
                .expect("active_runs poisoned");
            guard
                .get(target_id)
                .and_then(|a| a.worktree.as_ref())
                .map(|w| PathBuf::from(&w.worktree_dir))
        };
        let Some(wt_dir) = wt_dir else {
            return ToolExecutionOutput::err(
                "isolated worktree not prepared yet: call `triad_worktree_prepare` first",
            );
        };
        let file = args.get("path").and_then(Value::as_str).unwrap_or("");
        let old_text = args.get("old_text").and_then(Value::as_str).unwrap_or("");
        let new_text = args.get("new_text").and_then(Value::as_str).unwrap_or("");
        match apply_worktree_patch(&wt_dir, file, old_text, new_text) {
            Ok(diff_stat) => {
                // Any code modification invalidates prior test pass until re-tested.
                let mut guard = self
                    .service
                    .active_runs
                    .lock()
                    .expect("active_runs poisoned");
                if let Some(active) = guard.get_mut(target_id) {
                    active.last_test = None;
                }
                ToolExecutionOutput::ok_json(json!({
                    "ok": true,
                    "path": file,
                    "diff_stat": diff_stat,
                    "note": "code modified in isolated worktree; run triad_worktree_test before triad_build_submit",
                }))
            }
            Err(e) => ToolExecutionOutput::err(e),
        }
    }

    async fn exec_worktree_test(&self, ctx: &ToolContext, args: &Value) -> ToolExecutionOutput {
        let target_id = self.target_agent_id(ctx);
        let wt_dir = {
            let guard = self
                .service
                .active_runs
                .lock()
                .expect("active_runs poisoned");
            guard
                .get(target_id)
                .and_then(|a| a.worktree.as_ref())
                .map(|w| PathBuf::from(&w.worktree_dir))
        };
        let Some(wt_dir) = wt_dir else {
            return ToolExecutionOutput::err(
                "isolated worktree not prepared yet: call `triad_worktree_prepare` first",
            );
        };
        let program = args.get("program").and_then(Value::as_str).unwrap_or("");
        let cmd_args = parse_string_vec(args.get("args"));
        match run_worktree_test(&wt_dir, program, &cmd_args).await {
            Ok(res) => {
                let mut guard = self
                    .service
                    .active_runs
                    .lock()
                    .expect("active_runs poisoned");
                if let Some(active) = guard.get_mut(target_id) {
                    active.last_test = Some(res.clone());
                }
                ToolExecutionOutput::ok_json(json!({
                    "ok": res.exit_code == 0,
                    "test_result": res,
                }))
            }
            Err(e) => ToolExecutionOutput::err(e),
        }
    }

    fn exec_plugin_prepare(&self, ctx: &ToolContext, args: &Value) -> ToolExecutionOutput {
        let target_id = self.target_agent_id(ctx);
        let (run_id, default_pid, default_mode) = {
            let guard = self
                .service
                .active_runs
                .lock()
                .expect("active_runs poisoned");
            let Some(active) = guard.get(target_id) else {
                return ToolExecutionOutput::err("no active triad baton run for this agent");
            };
            if let Some(ref existing) = active.plugin_staging {
                return ToolExecutionOutput::ok_json(json!({
                    "ok": true,
                    "reused": true,
                    "staging": existing,
                }));
            }
            (
                active.run_id.clone(),
                active.proposal.as_ref().and_then(|p| p.plugin_id.clone()),
                active.proposal.as_ref().and_then(|p| p.plugin_mode.clone()),
            )
        };
        let pid = args
            .get("plugin_id")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .or(default_pid)
            .unwrap_or_default();
        if pid.is_empty() {
            return ToolExecutionOutput::err("triad_plugin_prepare requires `plugin_id`");
        }
        let plugins_dir = self.service.runtime.capabilities().plugins_dir();
        let mode = args
            .get("mode")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .or(default_mode)
            .unwrap_or_else(|| {
                if plugins_dir.join(&pid).is_dir() {
                    "improve".to_owned()
                } else {
                    "create".to_owned()
                }
            });

        match prepare_plugin_staging(
            &plugins_dir,
            &self.service.plugin_staging_root,
            &run_id,
            &pid,
            &mode,
        ) {
            Ok(handle) => {
                let mut guard = self
                    .service
                    .active_runs
                    .lock()
                    .expect("active_runs poisoned");
                if let Some(active) = guard.get_mut(target_id) {
                    active.plugin_staging = Some(handle.clone());
                    active.last_plugin_verify = None;
                }
                ToolExecutionOutput::ok_json(json!({
                    "ok": true,
                    "reused": false,
                    "staging": handle,
                }))
            }
            Err(e) => ToolExecutionOutput::err(e),
        }
    }

    fn exec_plugin_write(&self, ctx: &ToolContext, args: &Value) -> ToolExecutionOutput {
        let target_id = self.target_agent_id(ctx);
        let stage_dir = {
            let guard = self
                .service
                .active_runs
                .lock()
                .expect("active_runs poisoned");
            guard
                .get(target_id)
                .and_then(|a| a.plugin_staging.as_ref())
                .map(|s| PathBuf::from(&s.staging_dir))
        };
        let Some(stage_dir) = stage_dir else {
            return ToolExecutionOutput::err(
                "plugin staging not prepared yet: call `triad_plugin_prepare` first",
            );
        };
        let path = args.get("path").and_then(Value::as_str).unwrap_or("");
        let content = args.get("content").and_then(Value::as_str).unwrap_or("");
        match write_plugin_staging_file(&stage_dir, path, content) {
            Ok(msg) => {
                let mut guard = self
                    .service
                    .active_runs
                    .lock()
                    .expect("active_runs poisoned");
                if let Some(active) = guard.get_mut(target_id) {
                    active.last_plugin_verify = None;
                }
                ToolExecutionOutput::ok_json(json!({
                    "ok": true,
                    "detail": msg,
                    "note": "staging modified; run triad_plugin_verify before triad_build_submit",
                }))
            }
            Err(e) => ToolExecutionOutput::err(e),
        }
    }

    fn exec_plugin_patch(&self, ctx: &ToolContext, args: &Value) -> ToolExecutionOutput {
        let target_id = self.target_agent_id(ctx);
        let stage_dir = {
            let guard = self
                .service
                .active_runs
                .lock()
                .expect("active_runs poisoned");
            guard
                .get(target_id)
                .and_then(|a| a.plugin_staging.as_ref())
                .map(|s| PathBuf::from(&s.staging_dir))
        };
        let Some(stage_dir) = stage_dir else {
            return ToolExecutionOutput::err(
                "plugin staging not prepared yet: call `triad_plugin_prepare` first",
            );
        };
        let path = args.get("path").and_then(Value::as_str).unwrap_or("");
        let old_text = args.get("old_text").and_then(Value::as_str).unwrap_or("");
        let new_text = args.get("new_text").and_then(Value::as_str).unwrap_or("");
        match patch_plugin_staging_file(&stage_dir, path, old_text, new_text) {
            Ok(msg) => {
                let mut guard = self
                    .service
                    .active_runs
                    .lock()
                    .expect("active_runs poisoned");
                if let Some(active) = guard.get_mut(target_id) {
                    active.last_plugin_verify = None;
                }
                ToolExecutionOutput::ok_json(json!({
                    "ok": true,
                    "detail": msg,
                    "note": "staging modified; run triad_plugin_verify before triad_build_submit",
                }))
            }
            Err(e) => ToolExecutionOutput::err(e),
        }
    }

    async fn exec_plugin_verify(&self, ctx: &ToolContext, args: &Value) -> ToolExecutionOutput {
        let target_id = self.target_agent_id(ctx);
        let handle = {
            let guard = self
                .service
                .active_runs
                .lock()
                .expect("active_runs poisoned");
            guard.get(target_id).and_then(|a| a.plugin_staging.clone())
        };
        let Some(handle) = handle else {
            return ToolExecutionOutput::err(
                "plugin staging not prepared yet: call `triad_plugin_prepare` first",
            );
        };
        let program = args.get("program").and_then(Value::as_str);
        let cmd_args = parse_string_vec(args.get("args"));
        match verify_plugin_staging(&handle, program, &cmd_args).await {
            Ok(res) => {
                let mut guard = self
                    .service
                    .active_runs
                    .lock()
                    .expect("active_runs poisoned");
                if let Some(active) = guard.get_mut(target_id) {
                    active.last_plugin_verify = Some(res.clone());
                }
                ToolExecutionOutput::ok_json(json!({
                    "ok": res.all_passed,
                    "verify": res,
                }))
            }
            Err(e) => ToolExecutionOutput::err(e),
        }
    }

    fn exec_build_submit(&self, ctx: &ToolContext, args: &Value) -> ToolExecutionOutput {
        let mut guard = self
            .service
            .active_runs
            .lock()
            .expect("active_runs poisoned");
        let Some(active) = guard.get_mut(self.target_agent_id(ctx)) else {
            return ToolExecutionOutput::err("no active triad baton run for this agent");
        };
        if active.require_reflection && !active.lesson_updated_in_step {
            return ToolExecutionOutput::err(
                "upstream fault reflection required first: call `update_role_lesson` to revise or merge your builder role lesson based on Reviewer's rework feedback before calling `triad_build_submit`",
            );
        }
        let kind = active
            .proposal
            .as_ref()
            .map(|p| p.kind.as_str())
            .unwrap_or("sop");
        if kind == "plugin_evolve" {
            if active.plugin_staging.is_none() {
                return ToolExecutionOutput::err(
                    "plugin_evolve requires isolated staging (call triad_plugin_prepare, triad_plugin_write/patch, triad_plugin_verify)",
                );
            }
            match active.last_plugin_verify.as_ref() {
                Some(v) if v.all_passed => {}
                Some(v) => {
                    return ToolExecutionOutput::err(format!(
                        "0-Token gate blocked plugin_evolve submission: scan_passed={}, py_compile_ok={}, test_exit_code={}. Fix in staging or call `triad_build_reject_upstream`.",
                        v.scan_passed, v.py_compile_ok, v.test_exit_code
                    ));
                }
                None => {
                    return ToolExecutionOutput::err(
                        "0-Token gate blocked plugin_evolve submission: run `triad_plugin_verify` after your latest staging edit and achieve all_passed == true first",
                    );
                }
            }
        }
        if kind == "project_patch" {
            if active.worktree.is_none() {
                return ToolExecutionOutput::err(
                    "project_patch requires an isolated worktree (call triad_worktree_prepare, triad_worktree_patch, triad_worktree_test)",
                );
            }
            match active.last_test.as_ref() {
                Some(t) if t.exit_code == 0 && !t.timed_out => {}
                Some(t) => {
                    return ToolExecutionOutput::err(format!(
                        "0-Token gate blocked build submission: latest isolated test exited with code {}. Fix the patch or call `triad_build_reject_upstream` to hold Guardian (B) accountable.",
                        t.exit_code
                    ));
                }
                None => {
                    return ToolExecutionOutput::err(
                        "0-Token gate blocked build submission: run `triad_worktree_test` after your latest patch and achieve exit_code == 0 first",
                    );
                }
            }
        }

        let artifact_summary = args
            .get("artifact_summary")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_owned();
        let staged_title = args
            .get("staged_title")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .or_else(|| active.proposal.as_ref().map(|p| p.title.clone()))
            .unwrap_or_default();
        let staged_content = args
            .get("staged_content")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .or_else(|| active.proposal.as_ref().map(|p| p.draft_content.clone()))
            .unwrap_or_default();
        let staged_trigger = args
            .get("staged_trigger")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .or_else(|| active.proposal.as_ref().map(|p| p.trigger.clone()))
            .unwrap_or_default();
        let mut tags = parse_string_vec(args.get("tags"));
        if tags.is_empty() {
            if let Some(ref p) = active.proposal {
                tags = p.tags.clone();
            }
        }
        if artifact_summary.is_empty() {
            return ToolExecutionOutput::err(
                "triad_build_submit requires non-empty `artifact_summary`",
            );
        }
        if matches!(kind, "sop" | "memory" | "platform_issue") && staged_content.is_empty() {
            return ToolExecutionOutput::err(
                "triad_build_submit requires non-empty `staged_content` for sop/memory/platform_issue proposals",
            );
        }
        if matches!(kind, "sop" | "memory") {
            if let Some(reason) = crate::library::experiences::check_one_off_ticket_summary(
                &staged_title,
                &staged_content,
            ) {
                return ToolExecutionOutput::err(format!(
                    "rejected by experience metabolism guard: {reason}. Either generalize into reusable SOP or call `triad_build_reject_upstream`."
                ));
            }
        }

        active.build_submission = Some(BuildSubmission {
            artifact_summary,
            staged_title,
            staged_trigger,
            staged_content,
            tags,
            worktree: active.worktree.clone(),
            test_result: active.last_test.clone(),
            plugin_staging: active.plugin_staging.clone(),
            plugin_verify: active.last_plugin_verify.clone(),
        });
        ToolExecutionOutput::ok_json(json!({
            "ok": true,
            "run_id": active.run_id,
            "next_holder": "review",
        }))
    }

    fn exec_build_reject_upstream(&self, ctx: &ToolContext, args: &Value) -> ToolExecutionOutput {
        let upstream_fault = args
            .get("upstream_fault")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_owned();
        let evidence = args
            .get("evidence")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_owned();
        if upstream_fault.is_empty() || evidence.is_empty() {
            return ToolExecutionOutput::err(
                "triad_build_reject_upstream requires non-empty `upstream_fault` and `evidence`",
            );
        }

        let mut guard = self
            .service
            .active_runs
            .lock()
            .expect("active_runs poisoned");
        let Some(active) = guard.get_mut(self.target_agent_id(ctx)) else {
            return ToolExecutionOutput::err("no active triad baton run for this agent");
        };
        active.build_reject = Some(BuildUpstreamReject {
            upstream_fault,
            evidence,
        });
        ToolExecutionOutput::ok_json(json!({
            "ok": true,
            "run_id": active.run_id,
            "next_holder": "guardian_reflect_drop",
        }))
    }

    fn exec_verify_submit(&self, ctx: &ToolContext, args: &Value) -> ToolExecutionOutput {
        let decision = args
            .get("decision")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase();
        if !matches!(decision.as_str(), "promote" | "rework_c" | "drop") {
            return ToolExecutionOutput::err(
                "triad_verify_submit.decision must be one of: promote | rework_c | drop",
            );
        }
        let reason = args
            .get("reason")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_owned();
        let upstream_fault = args
            .get("upstream_fault")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_owned();
        if reason.is_empty() {
            return ToolExecutionOutput::err("triad_verify_submit requires non-empty `reason`");
        }
        if decision == "rework_c" && upstream_fault.is_empty() {
            return ToolExecutionOutput::err(
                "triad_verify_submit(rework_c) requires non-empty `upstream_fault` explaining what Builder (C) missed or polluted",
            );
        }

        let mut guard = self
            .service
            .active_runs
            .lock()
            .expect("active_runs poisoned");
        let Some(active) = guard.get_mut(self.target_agent_id(ctx)) else {
            return ToolExecutionOutput::err("no active triad baton run for this agent");
        };
        active.verify_decision = Some(VerifyDecision {
            decision: decision.clone(),
            reason,
            upstream_fault,
        });
        ToolExecutionOutput::ok_json(json!({
            "ok": true,
            "run_id": active.run_id,
            "decision": decision,
        }))
    }
}

pub(super) fn resolve_agent_repo_dir(
    workspace_root: &PathBuf,
    agent: &AgentConfig,
    base_cwd: &PathBuf,
) -> PathBuf {
    if let Some(ref ws) = agent.workspace {
        let trimmed = ws.trim();
        if !trimmed.is_empty() {
            let p = PathBuf::from(trimmed);
            if p.is_absolute() && p.is_dir() {
                return p;
            }
            let joined = workspace_root.join(trimmed);
            if joined.is_dir() {
                return joined;
            }
        }
    }
    if base_cwd.is_dir() {
        return base_cwd.clone();
    }
    workspace_root.clone()
}

/// Strictly read-only, argv-safe git inspection (`status` / `diff` / `log` / `show`).
pub(super) fn run_readonly_git(
    cwd: &PathBuf,
    action: &str,
    target: Option<&str>,
    max_lines: usize,
) -> ToolExecutionOutput {
    let mut cmd = Command::new("git");
    cmd.current_dir(cwd);
    let safe_target = target.map(str::trim).filter(|s| !s.is_empty());
    if let Some(t) = safe_target {
        if t.starts_with('-') || t.contains('\0') {
            return ToolExecutionOutput::err("invalid target: must not start with '-'");
        }
    }
    match action.trim().to_ascii_lowercase().as_str() {
        "status" => {
            cmd.args(["status", "--short", "--branch"]);
        }
        "diff" => {
            cmd.args(["diff", "--no-color"]);
            if let Some(t) = safe_target {
                cmd.arg("--").arg(t);
            } else {
                cmd.arg("--stat");
            }
        }
        "log" => {
            cmd.args(["log", "-n", "12", "--oneline", "--no-decorate"]);
            if let Some(t) = safe_target {
                cmd.arg("--").arg(t);
            }
        }
        "show" => {
            let rev = safe_target.unwrap_or("HEAD");
            cmd.args(["show", "--stat", "--no-color", rev]);
        }
        other => {
            return ToolExecutionOutput::err(format!(
                "unsupported triad_git_inspect action '{other}' (allowed: status, diff, log, show)"
            ));
        }
    }
    let output = match cmd.output() {
        Ok(o) => o,
        Err(e) => return ToolExecutionOutput::err(format!("git exec failed: {e}")),
    };
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    if !output.status.success() {
        return ToolExecutionOutput::err(format!(
            "git {action} failed ({}): {}",
            output.status,
            stderr.trim()
        ));
    }
    let cap = max_lines.clamp(20, 400);
    let lines: Vec<&str> = stdout.lines().collect();
    let mut body = lines
        .iter()
        .take(cap)
        .copied()
        .collect::<Vec<_>>()
        .join("\n");
    if lines.len() > cap {
        body.push_str(&format!(
            "\n... ({} more lines truncated)",
            lines.len() - cap
        ));
    }
    if body.trim().is_empty() {
        body = "(clean / empty output)".to_owned();
    }
    ToolExecutionOutput::ok_json(json!({ "ok": true, "action": action, "output": body }))
}

fn parse_string_vec(val: Option<&Value>) -> Vec<String> {
    val.and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty())
                .collect()
        })
        .unwrap_or_default()
}

fn def_triad_git_inspect() -> ToolDefinition {
    ToolDefinition {
        name: "triad_git_inspect".into(),
        description: "Strictly read-only git inspection (status / diff / log / show) on the agent repository.".into(),
        parameters: json!({
            "type": "object",
            "properties": {
                "action": { "type": "string", "enum": ["status", "diff", "log", "show"], "default": "status" },
                "target": { "type": "string", "description": "Optional relative file path or git revision (must not start with '-')." },
                "max_lines": { "type": "integer", "default": 160 }
            },
            "required": ["action"]
        }),
    }
}

fn def_update_role_lesson() -> ToolDefinition {
    ToolDefinition {
        name: "update_role_lesson".into(),
        description: "Update YOUR OWN role's self-reflection lesson book (hard cap <= 5 rules). Mandatory when reflecting on an upstream fault. When at 5/5 cap, you MUST use op='replace' or op='merge' instead of 'add'.".into(),
        parameters: json!({
            "type": "object",
            "properties": {
                "op": { "type": "string", "enum": ["add", "replace", "merge", "delete"] },
                "rule_id": { "type": "string", "description": "Target existing rule ID (required for replace/merge/delete)." },
                "merge_with_id": { "type": "string", "description": "Optional second rule ID to fold into rule_id and remove during op='merge'." },
                "text": { "type": "string", "description": "Concise, actionable rule (<= 240 chars). Required for add/replace/merge." },
                "reason": { "type": "string", "description": "What upstream fault or empirical test failure motivated this update." }
            },
            "required": ["op", "reason"]
        }),
    }
}

fn def_triad_propose() -> ToolDefinition {
    ToolDefinition {
        name: "triad_propose".into(),
        description: "Reviewer (A) submits a structured high-leverage proposal to Guardian (B), or submits 'noop'/'drop' to release the baton quietly.".into(),
        parameters: json!({
            "type": "object",
            "properties": {
                "action": { "type": "string", "enum": ["propose", "noop", "drop"] },
                "kind": { "type": "string", "enum": ["sop", "memory", "project_patch", "plugin_evolve", "platform_issue"] },
                "plugin_id": { "type": "string", "description": "Required when kind='plugin_evolve': target plugin ID under _ai/plugins/<id>." },
                "plugin_mode": { "type": "string", "enum": ["improve", "create"], "description": "For kind='plugin_evolve': improve an existing plugin or create a new one." },
                "title": { "type": "string", "description": "Concise proposal title." },
                "topic_key": { "type": "string", "description": "Stable short topic slug for deduplication & 24h cooldown." },
                "summary": { "type": "string", "description": "What problem/leverage was observed with exact file:line evidence." },
                "rationale": { "type": "string", "description": "Why this prevents future friction or contract breakage." },
                "target_paths": { "type": "array", "items": { "type": "string" }, "description": "Relative repo paths verified via read/grep." },
                "trigger": { "type": "string", "description": "For SOP: when future sessions should apply this." },
                "draft_content": { "type": "string", "description": "Concrete draft SOP/memory rule, patch plan, or sanitized repro." },
                "tags": { "type": "array", "items": { "type": "string" } }
            },
            "required": ["action", "summary"]
        }),
    }
}

fn def_triad_guard_vote() -> ToolDefinition {
    ToolDefinition {
        name: "triad_guard_vote".into(),
        description: "Guardian (B) casts Default-Deny gate decision on Reviewer (A)'s proposal: 'approve' passes baton to Builder (C), 'reject_to_a' returns baton to Reviewer (A) with upstream_fault for self-reflection.".into(),
        parameters: json!({
            "type": "object",
            "properties": {
                "decision": { "type": "string", "enum": ["approve", "reject_to_a"] },
                "reason": { "type": "string", "description": "Code/test-backed justification for approval or rejection." },
                "upstream_fault": { "type": "string", "description": "Required on reject_to_a: specific flaw in upstream Reviewer (A)'s judgment or evidence check." },
                "required_changes": { "type": "string", "description": "Optional concrete revision required if A chooses to revise." }
            },
            "required": ["decision", "reason"]
        }),
    }
}

fn def_triad_worktree_prepare() -> ToolDefinition {
    ToolDefinition {
        name: "triad_worktree_prepare".into(),
        description: "Builder (C) creates an isolated Git Worktree & branch for project_patch execution (never touches main working tree).".into(),
        parameters: json!({ "type": "object", "properties": {} }),
    }
}

fn def_triad_worktree_patch() -> ToolDefinition {
    ToolDefinition {
        name: "triad_worktree_patch".into(),
        description: "Builder (C) applies an exact targeted text replacement strictly inside the isolated Git Worktree.".into(),
        parameters: json!({
            "type": "object",
            "properties": {
                "path": { "type": "string", "description": "Relative path inside the isolated worktree." },
                "old_text": { "type": "string", "description": "Exact unique text to replace." },
                "new_text": { "type": "string", "description": "Replacement text." }
            },
            "required": ["path", "old_text", "new_text"]
        }),
    }
}

fn def_triad_worktree_test() -> ToolDefinition {
    ToolDefinition {
        name: "triad_worktree_test".into(),
        description: "Builder (C) runs an allowlisted test runner (pytest/cargo/npm/go/...) inside the isolated Git Worktree and captures real exit_code.".into(),
        parameters: json!({
            "type": "object",
            "properties": {
                "program": { "type": "string", "description": "Allowlisted test binary, e.g. 'pytest', 'cargo', 'pnpm', 'go'." },
                "args": { "type": "array", "items": { "type": "string" }, "description": "Argv list passed directly to program." }
            },
            "required": ["program"]
        }),
    }
}

fn def_triad_plugin_prepare() -> ToolDefinition {
    ToolDefinition {
        name: "triad_plugin_prepare".into(),
        description: "Builder (C) prepares an isolated plugin staging sandbox for kind='plugin_evolve' (copies live _ai/plugins/<id> for improve, or initializes clean layout for create; never mutates live plugins directly).".into(),
        parameters: json!({
            "type": "object",
            "properties": {
                "plugin_id": { "type": "string", "description": "Target plugin ID (kebab-case)." },
                "mode": { "type": "string", "enum": ["improve", "create"], "description": "Improve existing plugin or create new plugin." }
            },
            "required": ["plugin_id"]
        }),
    }
}

fn def_triad_plugin_write() -> ToolDefinition {
    ToolDefinition {
        name: "triad_plugin_write".into(),
        description: "Builder (C) writes or creates a file (PLUGIN.yaml, SKILL.md, scripts/*.py, tests/test_*.py) strictly inside the isolated plugin staging sandbox.".into(),
        parameters: json!({
            "type": "object",
            "properties": {
                "path": { "type": "string", "description": "Relative path inside plugin staging directory." },
                "content": { "type": "string", "description": "Complete file contents." }
            },
            "required": ["path", "content"]
        }),
    }
}

fn def_triad_plugin_patch() -> ToolDefinition {
    ToolDefinition {
        name: "triad_plugin_patch".into(),
        description: "Builder (C) applies an exact targeted replacement to an existing file inside the isolated plugin staging sandbox.".into(),
        parameters: json!({
            "type": "object",
            "properties": {
                "path": { "type": "string", "description": "Relative path inside plugin staging directory." },
                "old_text": { "type": "string", "description": "Exact unique text to replace." },
                "new_text": { "type": "string", "description": "Replacement text." }
            },
            "required": ["path", "old_text", "new_text"]
        }),
    }
}

fn def_triad_plugin_verify() -> ToolDefinition {
    ToolDefinition {
        name: "triad_plugin_verify".into(),
        description: "Builder (C) runs 0-Token verification on the staged plugin: PLUGIN.yaml validation + native Astmora Zero-Trust static_scan_pack + python3 py_compile + plugin test suite (exit_code == 0 required).".into(),
        parameters: json!({
            "type": "object",
            "properties": {
                "program": { "type": "string", "description": "Optional explicit allowlisted test runner (defaults to auto-discovered python3 -m unittest discover -s tests)." },
                "args": { "type": "array", "items": { "type": "string" } }
            }
        }),
    }
}

fn def_triad_build_submit() -> ToolDefinition {
    ToolDefinition {
        name: "triad_build_submit".into(),
        description: "Builder (C) submits the staged isolated artifact (or verified Worktree patch with test exit_code==0) to Reviewer (A) for final verification.".into(),
        parameters: json!({
            "type": "object",
            "properties": {
                "artifact_summary": { "type": "string", "description": "Concise summary of what was built and verified." },
                "staged_title": { "type": "string", "description": "Final title for SOP/memory/issue." },
                "staged_trigger": { "type": "string", "description": "For SOP: trigger scenario." },
                "staged_content": { "type": "string", "description": "Final clean Markdown/text content for SOP/memory/issue." },
                "tags": { "type": "array", "items": { "type": "string" } }
            },
            "required": ["artifact_summary"]
        }),
    }
}

fn def_triad_build_reject_upstream() -> ToolDefinition {
    ToolDefinition {
        name: "triad_build_reject_upstream".into(),
        description: "Builder (C) rejects an empirically broken/invalid proposal back to upstream Guardian (B) with real failure evidence, triggering Guardian self-reflection and dropping the run.".into(),
        parameters: json!({
            "type": "object",
            "properties": {
                "upstream_fault": { "type": "string", "description": "What Guardian (B) failed to catch before approving." },
                "evidence": { "type": "string", "description": "Exact test failure output, line mismatch, or contradiction observed." }
            },
            "required": ["upstream_fault", "evidence"]
        }),
    }
}

fn def_triad_verify_submit() -> ToolDefinition {
    ToolDefinition {
        name: "triad_verify_submit".into(),
        description: "Reviewer (A) completes final verification of Builder (C)'s isolated artifact: 'promote', 'rework_c' (triggers C self-reflection & rework), or 'drop'.".into(),
        parameters: json!({
            "type": "object",
            "properties": {
                "decision": { "type": "string", "enum": ["promote", "rework_c", "drop"] },
                "reason": { "type": "string", "description": "Concrete verification reasoning." },
                "upstream_fault": { "type": "string", "description": "Required on rework_c: specific defect or diff pollution in Builder (C)'s work." }
            },
            "required": ["decision", "reason"]
        }),
    }
}
