use super::*;

fn effective_security_policy_for_turn(
    mut policy: SecurityPolicy,
    agent: &AgentConfig,
    session: &HotSession,
    plan_read_only_locked: bool,
) -> SecurityPolicy {
    // Enforce optional per-agent / blueprint permission ceiling (strictly downward-only:
    // an agent may restrict itself to `read_only` or `workspace_write`, NEVER escalate above host policy!).
    if let Some(raw_mode) = agent
        .permission_mode
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        if let Ok(agent_cap) = raw_mode.parse::<PermissionMode>() {
            match (policy.mode, agent_cap) {
                (_, PermissionMode::ReadOnly) => {
                    policy.mode = PermissionMode::ReadOnly;
                    policy.protect_runtime_data = true;
                    policy.protect_sensitive_paths = true;
                    policy.read_only_git_guard = true;
                }
                (PermissionMode::DangerFullAccess, PermissionMode::WorkspaceWrite) => {
                    policy.mode = PermissionMode::WorkspaceWrite;
                    policy.protect_runtime_data = true;
                    policy.protect_sensitive_paths = true;
                }
                _ => {}
            }
        }
    }
    // Enforce per-session read-only ceiling (e.g. `session_open(read_only: true)` persists
    // `session.acp_mode = Some("read-only")` or `"plan"`). Strictly downward-only so read-only
    // retest windows can NEVER mutate the main working tree even under a writable host policy.
    let session_read_only = session.acp_mode.as_deref().is_some_and(|m| {
        matches!(
            m.trim().to_ascii_lowercase().as_str(),
            "read-only" | "read_only" | "readonly" | "plan"
        )
    });
    let fork_read_only = crate::domain::HubForkRole::from_capability(session.capability.as_deref())
        .is_some_and(crate::domain::HubForkRole::denies_workspace_fs_write);
    let hub_readonly_bg = agent.is_hub
        && (crate::domain::is_hub_mind_session_id(&session.id)
            || session.kind == SessionKind::Background);
    if session_read_only || fork_read_only || hub_readonly_bg || plan_read_only_locked {
        policy.mode = PermissionMode::ReadOnly;
        policy.protect_runtime_data = true;
        policy.protect_sensitive_paths = true;
        policy.read_only_git_guard = true;
    }
    policy
}

impl Runtime {
    #[allow(clippy::too_many_arguments)]
    pub(super) async fn enforce_security_policy(
        &self,
        agent: &AgentConfig,
        session: &HotSession,
        tool_name: &str,
        args: &Value,
        base_cwd: &Path,
        events: &Option<mpsc::UnboundedSender<RuntimeEvent>>,
        cancel_rx: &mut watch::Receiver<bool>,
    ) -> Result<Option<SandboxConfig>, String> {
        // Never activate Plan Mode read-only lock on hub decision-main planes in split-plane mode
        // where `plan_mode` is not mounted (otherwise `session_open` would deadlock permanently).
        let is_hub_split_main = agent.is_hub
            && session.kind == SessionKind::Main
            && self.runtime_policy().split_front_back_planes;
        let plan_read_only_locked = session.kind == SessionKind::Main
            && !is_hub_split_main
            && self
                .board
                .get_plan_state(&agent.id, &session.id)
                .map(|s| s.phase.is_read_only_locked())
                .unwrap_or(false);
        // During Plan Mode Drafting/AwaitingApproval, allow parallel read-only scouting forks
        // (`session_open(read_only=true)`), but block writable forks until `plan_mode(action="submit")`.
        if plan_read_only_locked && tool_name == "session_open" {
            let is_ro_fork = args
                .get("read_only")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            if !is_ro_fork {
                return Err(
                    "Plan Mode (Drafting) is read-only locked: pass `read_only: true` for parallel scouting forks, or call `plan_mode(action=\"submit\", ...)` to launch writable Wave windows."
                        .to_owned(),
                );
            }
        }
        let policy = effective_security_policy_for_turn(
            self.security_policy(),
            agent,
            session,
            plan_read_only_locked,
        );
        // If this session runs inside an isolated Fork Git worktree, lock security & OS sandbox
        // write boundaries strictly to that worktree root so parallel forks cannot touch main checkout!
        let effective_ws = self
            .worktrees
            .worktree_root_for_session(&session.id)
            .unwrap_or_else(|| self.workspace_root.clone());
        let mut verdict = if policy.disable_network && self.extensions.tool_requires_network(tool_name)
        {
            GuardVerdict::Deny {
                risk: RiskLevel::High,
                reason: format!("tool `{tool_name}` is blocked because network access is disabled"),
                summary: tool_name.to_owned(),
            }
        } else {
            evaluate_tool_security(
                &policy,
                tool_name,
                args,
                base_cwd,
                &effective_ws,
                self.agents.paths().data_dir(),
            )
        };

        // Kernel-enforced `write_scope` fence for parallel `worktree_write` Plan Wave forks:
        // prevents a sibling worker from mutating files outside its declared `write_scope`
        // (e.g., creating colliding test/config files outside its module).
        if matches!(verdict, GuardVerdict::Allow { .. })
            && session.kind == SessionKind::Fork
            && matches!(tool_name, "write" | "edit" | "apply_patch")
        {
            if let Ok(Some(node)) = self
                .board
                .find_running_dag_node_by_window(&agent.id, &session.id)
            {
                if node.exec_mode == crate::domain::DagNodeExecMode::WorktreeWrite
                    && !node.write_scope.is_empty()
                {
                    let targets = extract_mutated_paths_for_scope_check(tool_name, args);
                    for raw_path in targets {
                        if let Some(rel_violator) = wave_write_scope_violation(
                            base_cwd,
                            &effective_ws,
                            &raw_path,
                            &node.write_scope,
                        ) {
                            verdict = GuardVerdict::Deny {
                                risk: RiskLevel::Medium,
                                reason: format!(
                                    "Plan Wave node `{}` is fenced to write_scope {:?}; `{rel_violator}` is outside your declared scope (do not create/edit files outside your assigned module; shared tests belong in the QA wave)",
                                    node.id, node.write_scope
                                ),
                                summary: format!("out-of-scope `{tool_name}` on `{rel_violator}`"),
                            };
                            break;
                        }
                    }
                }
            }
        }

        // Pre-flight System One high-risk escalation: tighten Zero-Trust approval on mutating calls.
        if let GuardVerdict::Allow { ref sandbox } = verdict {
            if policy.mode != PermissionMode::ReadOnly
                && self.is_high_risk_turn(&agent.id, &session.id)
            {
                let is_mutating_tool = matches!(
                    tool_name,
                    "write" | "edit" | "apply_patch" | "pty"
                ) || (tool_name == "bash"
                    && !args
                        .get("command")
                        .and_then(Value::as_str)
                        .is_some_and(crate::runtime::security::is_strictly_readonly_shell_command));
                if is_mutating_tool {
                    verdict = GuardVerdict::AskApproval {
                        risk: RiskLevel::High,
                        reason: format!(
                            "pre-flight decision router flagged this turn as high-risk; confirm mutating `{tool_name}` before execution"
                        ),
                        summary: format!("high-risk `{tool_name}`"),
                        approval_key: format!("high_risk_turn:{}:{tool_name}", session.id),
                        sandbox_if_approved: sandbox.clone(),
                    };
                }
            }
        }

        // Enforce per-credential `require_approval` flags across built-in and `ToolProvider` tools.
        if let GuardVerdict::Allow { ref sandbox } = verdict {
            if policy.mode != PermissionMode::DangerFullAccess {
                let mut ref_ids = crate::runtime::credential_ops::extract_referenced_credential_ids(
                    tool_name, args,
                );
                for ext_id in self
                    .extensions
                    .collect_referenced_credential_ids(tool_name, args)
                {
                    if !ref_ids.iter().any(|x| x == &ext_id) {
                        ref_ids.push(ext_id);
                    }
                }
                for cred_id in ref_ids {
                    if let Ok(Some(view)) = self.credentials.get_view(&cred_id) {
                        if view.require_approval {
                            verdict = GuardVerdict::AskApproval {
                                risk: RiskLevel::High,
                                reason: format!(
                                    "using protected credential `{}` ({}) via `{tool_name}` requires approval",
                                    view.id, view.name
                                ),
                                summary: format!("{tool_name} using credential `{}`", view.id),
                                approval_key: format!("credential:{}:{tool_name}", view.id),
                                sandbox_if_approved: sandbox.clone(),
                            };
                            break;
                        }
                    }
                }
            }
        }

        match verdict {
            GuardVerdict::Allow { sandbox } => Ok(sandbox),
            GuardVerdict::Deny {
                risk,
                reason,
                summary,
            } => {
                let _ = self.archive.record_event(
                    &agent.id,
                    &session.id,
                    "security_audit",
                    &json!({
                        "action": "blocked",
                        "mode": policy.mode,
                        "tool_name": tool_name,
                        "risk": risk,
                        "reason": reason,
                        "summary": summary,
                    }),
                );
                self.publish_event(
                    &agent.id,
                    events,
                    RuntimeEvent::SecurityBlocked {
                        session_id: session.id.clone(),
                        tool_name: tool_name.to_owned(),
                        risk,
                        reason: reason.clone(),
                        summary,
                    },
                );
                Err(format!(
                    "security policy denied `{tool_name}` (risk={risk}): {reason}"
                ))
            }
            GuardVerdict::AskApproval {
                risk,
                reason,
                summary,
                approval_key,
                sandbox_if_approved,
            } => {
                if self
                    .approvals
                    .is_session_approved(&agent.id, &session.id, &approval_key)
                {
                    let _ = self.archive.record_event(
                        &agent.id,
                        &session.id,
                        "security_audit",
                        &json!({
                            "action": "session_allowlisted",
                            "tool_name": tool_name,
                            "risk": risk,
                            "approval_key": approval_key,
                            "summary": summary,
                        }),
                    );
                    return Ok(sandbox_if_approved);
                }

                if policy.is_approval_key_allowed(&approval_key) {
                    let _ = self.archive.record_event(
                        &agent.id,
                        &session.id,
                        "security_audit",
                        &json!({
                            "action": "project_allowlisted",
                            "tool_name": tool_name,
                            "risk": risk,
                            "approval_key": approval_key,
                            "summary": summary,
                        }),
                    );
                    return Ok(sandbox_if_approved);
                }

                if !policy.allow_interactive_approvals {
                    let _ = self.archive.record_event(
                        &agent.id,
                        &session.id,
                        "security_audit",
                        &json!({
                            "action": "approval_denied_headless",
                            "mode": policy.mode,
                            "tool_name": tool_name,
                            "risk": risk,
                            "approval_key": approval_key,
                            "reason": reason,
                            "summary": summary,
                        }),
                    );
                    self.publish_event(
                        &agent.id,
                        events,
                        RuntimeEvent::SecurityBlocked {
                            session_id: session.id.clone(),
                            tool_name: tool_name.to_owned(),
                            risk,
                            reason: reason.clone(),
                            summary,
                        },
                    );
                    return Err(format!(
                        "security policy requires approval for `{tool_name}` (risk={risk}): {reason}. Interactive approvals are disabled in headless mode; keep operations inside workspace or run with `--permission-mode danger_full_access`."
                    ));
                }

                let inferred_category = if approval_key
                    .trim()
                    .to_ascii_lowercase()
                    .starts_with("credential:")
                {
                    Some("credential".to_owned())
                } else {
                    None
                };
                let (req, rx) = self.approvals.create_review_request(ApprovalRequest {
                    id: String::new(),
                    agent_id: agent.id.clone(),
                    session_id: session.id.clone(),
                    tool_name: tool_name.to_owned(),
                    risk,
                    reason: reason.clone(),
                    summary: summary.clone(),
                    approval_key: approval_key.clone(),
                    created_at: Utc::now(),
                    source: None,
                    category: inferred_category.clone(),
                    title: None,
                    flow: None,
                    stage_index: None,
                    stage_total: None,
                    stage_label: None,
                    details: None,
                    allowed_decisions: Vec::new(),
                    downgrade_label: None,
                });
                let _ = self.archive.record_event(
                    &agent.id,
                    &session.id,
                    "security_audit",
                    &json!({
                        "action": "approval_requested",
                        "approval_id": req.id,
                        "tool_name": tool_name,
                        "risk": risk,
                        "category": inferred_category,
                        "approval_key": approval_key,
                        "reason": reason,
                        "summary": summary,
                    }),
                );
                self.publish_event(
                    &agent.id,
                    events,
                    RuntimeEvent::ApprovalRequired {
                        session_id: session.id.clone(),
                        approval_id: req.id.clone(),
                        tool_name: tool_name.to_owned(),
                        risk,
                        reason: reason.clone(),
                        summary: summary.clone(),
                        approval_key: approval_key.clone(),
                        source: None,
                        category: inferred_category,
                        title: None,
                        flow: None,
                        stage_index: None,
                        stage_total: None,
                        stage_label: None,
                        details: None,
                        allowed_decisions: Vec::new(),
                        downgrade_label: None,
                    },
                );

                let approval_started_ms = TraceCollector::now_ms();
                let approval_started = std::time::Instant::now();
                let approval_tracer = TraceCollector::new(
                    self.archive.clone(),
                    self.events_tx.clone(),
                    agent.id.clone(),
                    session.id.clone(),
                    format!("approval-{}", req.id),
                );
                let timeout = Duration::from_secs(policy.approval_timeout_secs.max(1));
                match self
                    .approvals
                    .wait_decision(&req.id, rx, cancel_rx, timeout)
                    .await
                {
                    Ok(
                        decision @ (ApprovalDecision::AllowOnce
                        | ApprovalDecision::AllowSession
                        | ApprovalDecision::AllowProject),
                    ) => {
                        let persisted_path = if matches!(decision, ApprovalDecision::AllowProject) {
                            match self.grant_project_approval_key(&approval_key) {
                                Ok(path) => Some(path.display().to_string()),
                                Err(err) => {
                                    tracing::warn!(
                                        approval_key = %approval_key,
                                        error = %err,
                                        "failed to persist project approval key to .astmora/policy.yaml"
                                    );
                                    None
                                }
                            }
                        } else {
                            None
                        };
                        let _ = self.archive.record_event(
                            &agent.id,
                            &session.id,
                            "security_audit",
                            &json!({
                                "action": if matches!(decision, ApprovalDecision::AllowProject) {
                                    "approval_granted_project"
                                } else {
                                    "approval_granted"
                                },
                                "approval_id": req.id,
                                "tool_name": tool_name,
                                "decision": decision,
                                "approval_key": approval_key,
                                "persisted_path": persisted_path,
                            }),
                        );
                        approval_tracer.record_span(
                            events.as_ref(),
                            None,
                            None,
                            0,
                            TraceSpanKind::Approval,
                            tool_name,
                            TraceSpanStatus::Ok,
                            approval_started_ms,
                            TraceCollector::elapsed_ms(approval_started),
                            "",
                            json!({ "approval_id": req.id, "risk": risk, "approval_key": approval_key }),
                            json!({ "decision": decision, "persisted_path": persisted_path }),
                            json!({}),
                        );
                        self.publish_event(
                            &agent.id,
                            events,
                            RuntimeEvent::ApprovalResolved {
                                session_id: session.id.clone(),
                                approval_id: req.id,
                                tool_name: tool_name.to_owned(),
                                decision,
                                reason: None,
                            },
                        );
                        Ok(sandbox_if_approved)
                    }
                    Ok(
                        ApprovalDecision::Downgrade {
                            reason: downgrade_reason,
                        }
                        | ApprovalDecision::Deny {
                            reason: downgrade_reason,
                        },
                    ) => {
                        let msg = downgrade_reason
                            .clone()
                            .filter(|s| !s.trim().is_empty())
                            .unwrap_or_else(|| "denied by operator".to_owned());
                        let _ = self.archive.record_event(
                            &agent.id,
                            &session.id,
                            "security_audit",
                            &json!({
                                "action": "approval_denied",
                                "approval_id": req.id,
                                "tool_name": tool_name,
                                "reason": msg,
                            }),
                        );
                        approval_tracer.record_span(
                            events.as_ref(),
                            None,
                            None,
                            0,
                            TraceSpanKind::Approval,
                            tool_name,
                            TraceSpanStatus::Denied,
                            approval_started_ms,
                            TraceCollector::elapsed_ms(approval_started),
                            "approval_denied",
                            json!({ "approval_id": req.id, "risk": risk, "approval_key": approval_key }),
                            json!({ "reason": msg }),
                            json!({}),
                        );
                        self.publish_event(
                            &agent.id,
                            events,
                            RuntimeEvent::ApprovalResolved {
                                session_id: session.id.clone(),
                                approval_id: req.id,
                                tool_name: tool_name.to_owned(),
                                decision: ApprovalDecision::Deny {
                                    reason: Some(msg.clone()),
                                },
                                reason: Some(msg.clone()),
                            },
                        );
                        Err(format!("security approval denied for `{tool_name}`: {msg}"))
                    }
                    Err(err_msg) => {
                        let _ = self.archive.record_event(
                            &agent.id,
                            &session.id,
                            "security_audit",
                            &json!({
                                "action": "approval_aborted",
                                "approval_id": req.id,
                                "tool_name": tool_name,
                                "reason": err_msg,
                            }),
                        );
                        let code = if err_msg.to_ascii_lowercase().contains("timeout")
                            || err_msg.to_ascii_lowercase().contains("timed out")
                        {
                            "approval_timeout"
                        } else {
                            "approval_denied"
                        };
                        let st = if code == "approval_timeout" {
                            TraceSpanStatus::Timeout
                        } else {
                            TraceSpanStatus::Denied
                        };
                        approval_tracer.record_span(
                            events.as_ref(),
                            None,
                            None,
                            0,
                            TraceSpanKind::Approval,
                            tool_name,
                            st,
                            approval_started_ms,
                            TraceCollector::elapsed_ms(approval_started),
                            code,
                            json!({ "approval_id": req.id, "risk": risk, "approval_key": approval_key }),
                            json!({ "reason": err_msg }),
                            json!({}),
                        );
                        self.publish_event(
                            &agent.id,
                            events,
                            RuntimeEvent::ApprovalResolved {
                                session_id: session.id.clone(),
                                approval_id: req.id,
                                tool_name: tool_name.to_owned(),
                                decision: ApprovalDecision::Deny {
                                    reason: Some(err_msg.clone()),
                                },
                                reason: Some(err_msg.clone()),
                            },
                        );
                        Err(format!(
                            "security approval failed for `{tool_name}`: {err_msg}"
                        ))
                    }
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(in crate::runtime) async fn run_review_flow(
        &self,
        agent: &AgentConfig,
        session: &HotSession,
        tool_name: &str,
        prompt: ToolApprovalPrompt,
        events: &Option<mpsc::UnboundedSender<RuntimeEvent>>,
        cancel_rx: &mut watch::Receiver<bool>,
    ) -> Result<ReviewOutcome, String> {
        let policy = self.security_policy();
        let stages: Vec<ReviewStageSpec> = if !prompt.stages.is_empty() {
            prompt.stages.clone()
        } else {
            match prompt.flow.trim().to_ascii_lowercase().as_str() {
                "multi-stage" => vec![
                    ReviewStageSpec {
                        label: "业务初审".to_owned(),
                        role: Some("reviewer".to_owned()),
                        allowed_decisions: Vec::new(),
                    },
                    ReviewStageSpec {
                        label: "安全终审".to_owned(),
                        role: Some("admin".to_owned()),
                        allowed_decisions: Vec::new(),
                    },
                ],
                _ => vec![ReviewStageSpec {
                    label: "人工审核".to_owned(),
                    role: None,
                    allowed_decisions: Vec::new(),
                }],
            }
        };

        let mut base_allowed: Vec<String> = Vec::new();
        for raw in &prompt.allowed_decisions {
            let norm = raw.trim().to_ascii_lowercase();
            if !norm.is_empty() && !base_allowed.iter().any(|x| x == &norm) {
                base_allowed.push(norm);
            }
        }
        if base_allowed.is_empty() {
            base_allowed = vec![
                "allow_once".to_owned(),
                "allow_session".to_owned(),
                "allow_project".to_owned(),
                "deny".to_owned(),
            ];
            if prompt.downgrade_arguments.is_some() {
                base_allowed.insert(1, "downgrade".to_owned());
            }
        } else if prompt.downgrade_arguments.is_none() {
            base_allowed.retain(|d| d != "downgrade");
        }

        let allow_session_allowed = base_allowed.iter().any(|d| d == "allow_session");
        let allow_project_allowed = base_allowed.iter().any(|d| d == "allow_project");

        if allow_session_allowed
            && self
                .approvals
                .is_session_approved(&agent.id, &session.id, &prompt.approval_key)
        {
            let _ = self.archive.record_event(
                &agent.id,
                &session.id,
                "security_audit",
                &json!({
                    "action": "review_session_allowlisted",
                    "source": prompt.source,
                    "tool_name": tool_name,
                    "risk": prompt.risk,
                    "approval_key": prompt.approval_key,
                    "summary": prompt.summary,
                }),
            );
            return Ok(ReviewOutcome {
                decision_label: "approved".to_owned(),
                effective_args: prompt.approved_arguments,
            });
        }

        if allow_project_allowed && policy.is_approval_key_allowed(&prompt.approval_key) {
            let _ = self.archive.record_event(
                &agent.id,
                &session.id,
                "security_audit",
                &json!({
                    "action": "review_project_allowlisted",
                    "source": prompt.source,
                    "tool_name": tool_name,
                    "risk": prompt.risk,
                    "approval_key": prompt.approval_key,
                    "summary": prompt.summary,
                }),
            );
            return Ok(ReviewOutcome {
                decision_label: "approved".to_owned(),
                effective_args: prompt.approved_arguments,
            });
        }

        let ticket_id = format!("rev-{}", &uuid::Uuid::new_v4().simple().to_string()[..8]);
        let created_at_str = Utc::now().to_rfc3339();
        let stage_total = stages.len() as u32;
        let flow_name = if prompt.flow.trim().is_empty() {
            "single-human".to_owned()
        } else {
            prompt.flow.trim().to_owned()
        };

        let mut ticket = ReviewTicketRecord {
            id: ticket_id.clone(),
            agent_id: agent.id.clone(),
            session_id: session.id.clone(),
            tool_name: tool_name.to_owned(),
            source: prompt.source.clone(),
            category: prompt.category.clone().unwrap_or_default(),
            flow: flow_name.clone(),
            risk: prompt.risk.to_string(),
            title: prompt.title.clone(),
            summary: prompt.summary.clone(),
            reason: prompt.reason.clone(),
            approval_key: prompt.approval_key.clone(),
            stage_index: 1,
            stage_total,
            stage_label: stages[0].label.clone(),
            details: prompt.details.clone().unwrap_or(Value::Null),
            allowed_decisions: base_allowed.clone(),
            stages_history: Value::Array(Vec::new()),
            status: "pending".to_owned(),
            final_decision: None,
            decision_reason: None,
            created_at: created_at_str.clone(),
            updated_at: created_at_str.clone(),
            resolved_at: None,
        };

        if !policy.allow_interactive_approvals {
            let deny_msg = format!(
                "review policy requires approval for `{tool_name}` (risk={}): {}. Interactive approvals are disabled in headless mode.",
                prompt.risk, prompt.reason
            );
            ticket.status = "rejected".to_owned();
            ticket.final_decision = Some("deny".to_owned());
            ticket.decision_reason = Some(deny_msg.clone());
            ticket.resolved_at = Some(Utc::now().to_rfc3339());
            ticket.updated_at = ticket.resolved_at.clone().unwrap_or(created_at_str);
            let _ = self.archive.upsert_review_ticket(&ticket);
            let _ = self.archive.record_event(
                &agent.id,
                &session.id,
                "security_audit",
                &json!({
                    "action": "review_denied_headless",
                    "ticket_id": ticket_id,
                    "source": prompt.source,
                    "tool_name": tool_name,
                    "risk": prompt.risk,
                    "reason": prompt.reason,
                }),
            );
            self.publish_event(
                &agent.id,
                events,
                RuntimeEvent::SecurityBlocked {
                    session_id: session.id.clone(),
                    tool_name: tool_name.to_owned(),
                    risk: prompt.risk,
                    reason: prompt.reason.clone(),
                    summary: prompt.summary.clone(),
                },
            );
            return Err(deny_msg);
        }

        let _ = self.archive.upsert_review_ticket(&ticket);
        let _ = self.archive.record_event(
            &agent.id,
            &session.id,
            "security_audit",
            &json!({
                "action": "review_requested",
                "ticket_id": ticket_id,
                "source": prompt.source,
                "category": prompt.category,
                "flow": flow_name,
                "stage_total": stage_total,
                "tool_name": tool_name,
                "risk": prompt.risk,
                "title": prompt.title,
                "summary": prompt.summary,
            }),
        );

        let timeout = Duration::from_secs(
            prompt
                .timeout_secs
                .unwrap_or(policy.approval_timeout_secs)
                .max(1),
        );
        let mut stages_history: Vec<Value> = Vec::new();

        for (idx, stage) in stages.iter().enumerate() {
            let stage_index = (idx + 1) as u32;
            let approval_id = if stage_index == 1 {
                ticket_id.clone()
            } else {
                format!("{ticket_id}-s{stage_index}")
            };
            let mut stage_allowed = if !stage.allowed_decisions.is_empty() {
                stage
                    .allowed_decisions
                    .iter()
                    .map(|s| s.trim().to_ascii_lowercase())
                    .filter(|s| !s.is_empty())
                    .collect::<Vec<_>>()
            } else {
                base_allowed.clone()
            };
            if prompt.downgrade_arguments.is_none() {
                stage_allowed.retain(|d| d != "downgrade");
            }

            let req = ApprovalRequest {
                id: approval_id.clone(),
                agent_id: agent.id.clone(),
                session_id: session.id.clone(),
                tool_name: tool_name.to_owned(),
                risk: prompt.risk,
                reason: prompt.reason.clone(),
                summary: prompt.summary.clone(),
                approval_key: prompt.approval_key.clone(),
                created_at: Utc::now(),
                source: Some(prompt.source.clone()),
                category: prompt.category.clone(),
                title: Some(prompt.title.clone()),
                flow: Some(flow_name.clone()),
                stage_index: Some(stage_index),
                stage_total: Some(stage_total),
                stage_label: Some(stage.label.clone()),
                details: prompt.details.clone(),
                allowed_decisions: stage_allowed.clone(),
                downgrade_label: prompt.downgrade_label.clone(),
            };
            let (registered, rx) = self.approvals.create_review_request(req);

            ticket.stage_index = stage_index;
            ticket.stage_label = stage.label.clone();
            ticket.allowed_decisions = stage_allowed.clone();
            ticket.stages_history = Value::Array(stages_history.clone());
            ticket.updated_at = Utc::now().to_rfc3339();
            let _ = self.archive.upsert_review_ticket(&ticket);

            self.publish_event(
                &agent.id,
                events,
                RuntimeEvent::ApprovalRequired {
                    session_id: session.id.clone(),
                    approval_id: registered.id.clone(),
                    tool_name: tool_name.to_owned(),
                    risk: prompt.risk,
                    reason: prompt.reason.clone(),
                    summary: prompt.summary.clone(),
                    approval_key: prompt.approval_key.clone(),
                    source: Some(prompt.source.clone()),
                    category: prompt.category.clone(),
                    title: Some(prompt.title.clone()),
                    flow: Some(flow_name.clone()),
                    stage_index: Some(stage_index),
                    stage_total: Some(stage_total),
                    stage_label: Some(stage.label.clone()),
                    details: prompt.details.clone(),
                    allowed_decisions: stage_allowed.clone(),
                    downgrade_label: prompt.downgrade_label.clone(),
                },
            );

            let stage_started_ms = TraceCollector::now_ms();
            let stage_started = std::time::Instant::now();
            let tracer = TraceCollector::new(
                self.archive.clone(),
                self.events_tx.clone(),
                agent.id.clone(),
                session.id.clone(),
                format!("review-{}", registered.id),
            );

            match self
                .approvals
                .wait_decision(&registered.id, rx, cancel_rx, timeout)
                .await
            {
                Ok(
                    decision @ (ApprovalDecision::AllowOnce
                    | ApprovalDecision::AllowSession
                    | ApprovalDecision::AllowProject),
                ) => {
                    let decision_kind = decision.kind_str().to_owned();
                    stages_history.push(json!({
                        "stage_index": stage_index,
                        "stage_label": stage.label,
                        "approval_id": registered.id,
                        "decision": decision_kind,
                        "at": Utc::now().to_rfc3339(),
                    }));
                    tracer.record_span(
                        events.as_ref(),
                        None,
                        None,
                        0,
                        TraceSpanKind::Approval,
                        tool_name,
                        TraceSpanStatus::Ok,
                        stage_started_ms,
                        TraceCollector::elapsed_ms(stage_started),
                        "",
                        json!({
                            "ticket_id": ticket_id,
                            "approval_id": registered.id,
                            "stage_index": stage_index,
                            "stage_total": stage_total,
                        }),
                        json!({ "decision": decision_kind }),
                        json!({}),
                    );
                    self.publish_event(
                        &agent.id,
                        events,
                        RuntimeEvent::ApprovalResolved {
                            session_id: session.id.clone(),
                            approval_id: registered.id.clone(),
                            tool_name: tool_name.to_owned(),
                            decision: decision.clone(),
                            reason: None,
                        },
                    );
                    if stage_index < stage_total {
                        ticket.stages_history = Value::Array(stages_history.clone());
                        ticket.updated_at = Utc::now().to_rfc3339();
                        let _ = self.archive.upsert_review_ticket(&ticket);
                        continue;
                    }

                    let persisted_path = if matches!(decision, ApprovalDecision::AllowProject)
                        && stage_allowed.iter().any(|d| d == "allow_project")
                    {
                        self.grant_project_approval_key(&prompt.approval_key)
                            .ok()
                            .map(|p| p.display().to_string())
                    } else {
                        None
                    };
                    let now_done = Utc::now().to_rfc3339();
                    ticket.status = "approved".to_owned();
                    ticket.final_decision = Some(decision_kind.clone());
                    ticket.stages_history = Value::Array(stages_history);
                    ticket.updated_at = now_done.clone();
                    ticket.resolved_at = Some(now_done);
                    let _ = self.archive.upsert_review_ticket(&ticket);
                    let _ = self.archive.record_event(
                        &agent.id,
                        &session.id,
                        "security_audit",
                        &json!({
                            "action": "review_approved",
                            "ticket_id": ticket_id,
                            "source": prompt.source,
                            "tool_name": tool_name,
                            "decision": decision_kind,
                            "persisted_path": persisted_path,
                        }),
                    );
                    return Ok(ReviewOutcome {
                        decision_label: "approved".to_owned(),
                        effective_args: prompt.approved_arguments,
                    });
                }
                Ok(ApprovalDecision::Downgrade { reason }) => {
                    let msg = reason
                        .clone()
                        .filter(|s| !s.trim().is_empty())
                        .unwrap_or_else(|| "downgraded to safe mode by reviewer".to_owned());
                    stages_history.push(json!({
                        "stage_index": stage_index,
                        "stage_label": stage.label,
                        "approval_id": registered.id,
                        "decision": "downgrade",
                        "reason": msg,
                        "at": Utc::now().to_rfc3339(),
                    }));
                    self.publish_event(
                        &agent.id,
                        events,
                        RuntimeEvent::ApprovalResolved {
                            session_id: session.id.clone(),
                            approval_id: registered.id.clone(),
                            tool_name: tool_name.to_owned(),
                            decision: ApprovalDecision::Downgrade {
                                reason: Some(msg.clone()),
                            },
                            reason: Some(msg.clone()),
                        },
                    );
                    let Some(downgrade_args) = prompt.downgrade_arguments.clone() else {
                        let now_done = Utc::now().to_rfc3339();
                        ticket.status = "rejected".to_owned();
                        ticket.final_decision = Some("deny".to_owned());
                        ticket.decision_reason = Some(
                            "downgrade requested but no downgrade arguments defined".to_owned(),
                        );
                        ticket.stages_history = Value::Array(stages_history);
                        ticket.updated_at = now_done.clone();
                        ticket.resolved_at = Some(now_done);
                        let _ = self.archive.upsert_review_ticket(&ticket);
                        return Err(format!(
                            "review downgrade unavailable for `{tool_name}` (fail-closed)"
                        ));
                    };
                    tracer.record_span(
                        events.as_ref(),
                        None,
                        None,
                        0,
                        TraceSpanKind::Approval,
                        tool_name,
                        TraceSpanStatus::Ok,
                        stage_started_ms,
                        TraceCollector::elapsed_ms(stage_started),
                        "",
                        json!({ "ticket_id": ticket_id, "approval_id": registered.id }),
                        json!({ "decision": "downgrade", "reason": msg }),
                        json!({}),
                    );
                    let now_done = Utc::now().to_rfc3339();
                    ticket.status = "downgraded".to_owned();
                    ticket.final_decision = Some("downgrade".to_owned());
                    ticket.decision_reason = Some(msg.clone());
                    ticket.stages_history = Value::Array(stages_history);
                    ticket.updated_at = now_done.clone();
                    ticket.resolved_at = Some(now_done);
                    let _ = self.archive.upsert_review_ticket(&ticket);
                    let _ = self.archive.record_event(
                        &agent.id,
                        &session.id,
                        "security_audit",
                        &json!({
                            "action": "review_downgraded",
                            "ticket_id": ticket_id,
                            "source": prompt.source,
                            "tool_name": tool_name,
                            "reason": msg,
                        }),
                    );
                    return Ok(ReviewOutcome {
                        decision_label: "downgraded".to_owned(),
                        effective_args: downgrade_args,
                    });
                }
                Ok(ApprovalDecision::Deny { reason }) => {
                    let msg = reason
                        .clone()
                        .filter(|s| !s.trim().is_empty())
                        .unwrap_or_else(|| "rejected by reviewer".to_owned());
                    stages_history.push(json!({
                        "stage_index": stage_index,
                        "stage_label": stage.label,
                        "approval_id": registered.id,
                        "decision": "deny",
                        "reason": msg,
                        "at": Utc::now().to_rfc3339(),
                    }));
                    tracer.record_span(
                        events.as_ref(),
                        None,
                        None,
                        0,
                        TraceSpanKind::Approval,
                        tool_name,
                        TraceSpanStatus::Denied,
                        stage_started_ms,
                        TraceCollector::elapsed_ms(stage_started),
                        "approval_denied",
                        json!({ "ticket_id": ticket_id, "approval_id": registered.id }),
                        json!({ "reason": msg }),
                        json!({}),
                    );
                    self.publish_event(
                        &agent.id,
                        events,
                        RuntimeEvent::ApprovalResolved {
                            session_id: session.id.clone(),
                            approval_id: registered.id.clone(),
                            tool_name: tool_name.to_owned(),
                            decision: ApprovalDecision::Deny {
                                reason: Some(msg.clone()),
                            },
                            reason: Some(msg.clone()),
                        },
                    );
                    let now_done = Utc::now().to_rfc3339();
                    ticket.status = "rejected".to_owned();
                    ticket.final_decision = Some("deny".to_owned());
                    ticket.decision_reason = Some(msg.clone());
                    ticket.stages_history = Value::Array(stages_history);
                    ticket.updated_at = now_done.clone();
                    ticket.resolved_at = Some(now_done);
                    let _ = self.archive.upsert_review_ticket(&ticket);
                    let _ = self.archive.record_event(
                        &agent.id,
                        &session.id,
                        "security_audit",
                        &json!({
                            "action": "review_rejected",
                            "ticket_id": ticket_id,
                            "source": prompt.source,
                            "tool_name": tool_name,
                            "reason": msg,
                        }),
                    );
                    return Err(format!("review rejected for `{tool_name}`: {msg}"));
                }
                Err(err_msg) => {
                    let is_timeout = err_msg.to_ascii_lowercase().contains("timeout")
                        || err_msg.to_ascii_lowercase().contains("timed out");
                    let next_status = if is_timeout { "expired" } else { "rejected" };
                    stages_history.push(json!({
                        "stage_index": stage_index,
                        "stage_label": stage.label,
                        "approval_id": registered.id,
                        "decision": next_status,
                        "reason": err_msg,
                        "at": Utc::now().to_rfc3339(),
                    }));
                    tracer.record_span(
                        events.as_ref(),
                        None,
                        None,
                        0,
                        TraceSpanKind::Approval,
                        tool_name,
                        if is_timeout {
                            TraceSpanStatus::Timeout
                        } else {
                            TraceSpanStatus::Denied
                        },
                        stage_started_ms,
                        TraceCollector::elapsed_ms(stage_started),
                        if is_timeout {
                            "approval_timeout"
                        } else {
                            "approval_denied"
                        },
                        json!({ "ticket_id": ticket_id, "approval_id": registered.id }),
                        json!({ "reason": err_msg }),
                        json!({}),
                    );
                    self.publish_event(
                        &agent.id,
                        events,
                        RuntimeEvent::ApprovalResolved {
                            session_id: session.id.clone(),
                            approval_id: registered.id.clone(),
                            tool_name: tool_name.to_owned(),
                            decision: ApprovalDecision::Deny {
                                reason: Some(err_msg.clone()),
                            },
                            reason: Some(err_msg.clone()),
                        },
                    );
                    let now_done = Utc::now().to_rfc3339();
                    ticket.status = next_status.to_owned();
                    ticket.final_decision = Some("deny".to_owned());
                    ticket.decision_reason = Some(err_msg.clone());
                    ticket.stages_history = Value::Array(stages_history);
                    ticket.updated_at = now_done.clone();
                    ticket.resolved_at = Some(now_done);
                    let _ = self.archive.upsert_review_ticket(&ticket);
                    let _ = self.archive.record_event(
                        &agent.id,
                        &session.id,
                        "security_audit",
                        &json!({
                            "action": "review_aborted",
                            "ticket_id": ticket_id,
                            "source": prompt.source,
                            "tool_name": tool_name,
                            "status": next_status,
                            "reason": err_msg,
                        }),
                    );
                    return Err(format!("review failed for `{tool_name}`: {err_msg}"));
                }
            }
        }

        Err(format!(
            "review flow exhausted without decision for `{tool_name}`"
        ))
    }
}

pub(in crate::runtime) struct ReviewOutcome {
    pub decision_label: String,
    pub effective_args: Value,
}

fn extract_mutated_paths_for_scope_check(tool_name: &str, args: &Value) -> Vec<String> {
    match tool_name {
        "write" | "edit" => args
            .get("path")
            .and_then(Value::as_str)
            .map(|p| vec![p.trim().to_owned()])
            .unwrap_or_default(),
        "apply_patch" => {
            let mut out = Vec::new();
            if let Some(patch) = args.get("patch").or_else(|| args.get("input")).and_then(Value::as_str) {
                for line in patch.lines() {
                    let trimmed = line.trim();
                    for prefix in ["*** Update File:", "*** Add File:", "*** Delete File:"] {
                        if let Some(rest) = trimmed.strip_prefix(prefix) {
                            let p = rest.trim();
                            if !p.is_empty() {
                                out.push(p.to_owned());
                            }
                        }
                    }
                }
            }
            out
        }
        _ => Vec::new(),
    }
}

fn lexical_normalize_path(path: &Path) -> PathBuf {
    use std::path::Component;
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

/// Return `Some(violating_rel_path)` if `raw_path` falls outside all declared `write_scope` entries
/// for a `worktree_write` Wave node; `None` when allowed.
fn wave_write_scope_violation(
    base_cwd: &Path,
    effective_ws: &Path,
    raw_path: &str,
    write_scope: &[String],
) -> Option<String> {
    if write_scope.is_empty() || raw_path.trim().is_empty() {
        return None;
    }
    if write_scope
        .iter()
        .any(|s| crate::runtime::wave_scheduler::normalize_scope_path(s) == "*")
    {
        return None;
    }
    let ws_canon = std::fs::canonicalize(effective_ws)
        .unwrap_or_else(|_| lexical_normalize_path(effective_ws));
    let cwd_canon =
        std::fs::canonicalize(base_cwd).unwrap_or_else(|_| lexical_normalize_path(base_cwd));
    let candidate = Path::new(raw_path.trim());
    let abs = if candidate.is_absolute() {
        lexical_normalize_path(candidate)
    } else {
        lexical_normalize_path(&cwd_canon.join(candidate))
    };
    let rel = match abs.strip_prefix(&ws_canon) {
        Ok(r) => r.to_string_lossy().to_string(),
        Err(_) => raw_path.trim().to_owned(),
    };
    let rel_norm = crate::runtime::wave_scheduler::normalize_scope_path(&rel);
    if rel_norm.is_empty() {
        return None;
    }
    let allowed = write_scope.iter().any(|scope| {
        let s_norm = crate::runtime::wave_scheduler::normalize_scope_path(scope);
        if s_norm == "*" {
            return true;
        }
        rel_norm == s_norm || rel_norm.starts_with(&format!("{s_norm}/"))
    });
    if allowed {
        None
    } else {
        Some(rel_norm)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn session_read_only_acp_mode_enforces_readonly_and_git_mutation_guard() {
        let tmp = tempdir().unwrap();
        let ws = tmp.path().join("ws");
        let data = ws.join(".data");
        std::fs::create_dir_all(&ws).unwrap();
        std::fs::create_dir_all(&data).unwrap();

        let agent = AgentConfig::default_hub();
        let mut ro_session = HotSession::new_main(&agent.id);
        ro_session.acp_mode = Some("read-only".into());

        // Even under a writable or DangerFullAccess host policy, a `read-only` session is capped
        // downward to ReadOnly + `read_only_git_guard = true`.
        for host in [
            SecurityPolicy::workspace_write(),
            SecurityPolicy::danger_full_access(),
        ] {
            let eff = effective_security_policy_for_turn(host, &agent, &ro_session, false);
            assert_eq!(eff.mode, PermissionMode::ReadOnly);
            assert!(eff.read_only_git_guard);
            match evaluate_tool_security(
                &eff,
                "bash",
                &json!({"command": "git stash"}),
                &ws,
                &ws,
                &data,
            ) {
                GuardVerdict::Deny { reason, .. } => {
                    assert!(reason.contains("stash"), "{reason}");
                    assert!(
                        reason.contains("只读/复测窗口严禁变更主仓工作树"),
                        "{reason}"
                    );
                }
                other => panic!("expected Deny for read-only session git stash, got {other:?}"),
            }
            assert!(matches!(
                evaluate_tool_security(
                    &eff,
                    "bash",
                    &json!({"command": "git status && git diff"}),
                    &ws,
                    &ws,
                    &data,
                ),
                GuardVerdict::Allow { .. }
            ));
        }

        // Normal dev session (`acp_mode = None`) retains host `WorkspaceWrite` without git guard.
        let normal_session = HotSession::new_main(&agent.id);
        let eff_normal = effective_security_policy_for_turn(
            SecurityPolicy::workspace_write(),
            &agent,
            &normal_session,
            false,
        );
        assert_eq!(eff_normal.mode, PermissionMode::WorkspaceWrite);
        assert!(!eff_normal.read_only_git_guard);
        assert!(matches!(
            evaluate_tool_security(
                &eff_normal,
                "bash",
                &json!({"command": "git stash"}),
                &ws,
                &ws,
                &data,
            ),
            GuardVerdict::Allow { .. }
        ));
    }

    #[test]
    fn hub_brain_ops_and_background_gatekeeper_enforce_read_only_policy() {
        let tmp = tempfile::tempdir().unwrap();
        let ws = tmp.path().join("ws");
        let data = tmp.path().join("data");
        std::fs::create_dir_all(&ws).unwrap();
        std::fs::create_dir_all(&data).unwrap();

        let hub = AgentConfig::default_hub();
        let mut ops_sess = HotSession::new_main(&hub.id);
        ops_sess.id = crate::domain::BRAIN_OPS_SESSION_ID.to_owned();
        ops_sess.kind = SessionKind::Background;

        let mut gk_sess = HotSession::new_main(&hub.id);
        gk_sess.id = "bg-gatekeeper-approval-12345678".to_owned();
        gk_sess.kind = SessionKind::Background;
        gk_sess.capability = Some("hub_gatekeeper".to_owned());

        for sess in [&ops_sess, &gk_sess] {
            let eff = effective_security_policy_for_turn(
                SecurityPolicy::workspace_write(),
                &hub,
                sess,
                false,
            );
            assert_eq!(eff.mode, PermissionMode::ReadOnly);
            assert!(eff.read_only_git_guard);
            // Strictly read-only diagnostic commands stay allowed.
            assert!(matches!(
                evaluate_tool_security(
                    &eff,
                    "bash",
                    &json!({"command": "git status"}),
                    &ws,
                    &ws,
                    &data,
                ),
                GuardVerdict::Allow { .. }
            ));
            // Mutating shell commands and file writes are denied at the kernel boundary.
            assert!(matches!(
                evaluate_tool_security(
                    &eff,
                    "bash",
                    &json!({"command": "touch pwned.txt"}),
                    &ws,
                    &ws,
                    &data,
                ),
                GuardVerdict::Deny { .. }
            ));
            assert!(matches!(
                evaluate_tool_security(
                    &eff,
                    "write",
                    &json!({"path": "foo.rs", "content": "x"}),
                    &ws,
                    &ws,
                    &data,
                ),
                GuardVerdict::Deny { .. }
            ));
        }
    }

    #[test]
    fn plan_mode_drafting_enforces_read_only_lock_downward() {
        let agent = AgentConfig::default_hub();
        let main_session = HotSession::new_main(&agent.id);
        let eff = effective_security_policy_for_turn(
            SecurityPolicy::workspace_write(),
            &agent,
            &main_session,
            true,
        );
        assert_eq!(eff.mode, PermissionMode::ReadOnly);
        assert!(eff.read_only_git_guard);
    }

    #[test]
    fn wave_write_scope_fence_allows_assigned_files_and_blocks_drift() {
        let tmp = tempdir().unwrap();
        let wt = tmp.path().join("wt");
        std::fs::create_dir_all(wt.join("src")).unwrap();
        let scope = vec!["src/cli.py".to_owned()];

        assert_eq!(wave_write_scope_violation(&wt, &wt, "src/cli.py", &scope), None);
        assert_eq!(
            wave_write_scope_violation(&wt, &wt, "./src/cli.py", &scope),
            None
        );
        assert_eq!(
            wave_write_scope_violation(&wt, &wt, "tests/test_cli.py", &scope).as_deref(),
            Some("tests/test_cli.py")
        );
        assert_eq!(
            wave_write_scope_violation(&wt, &wt, "src/../tests/conftest.py", &scope).as_deref(),
            Some("tests/conftest.py")
        );
        assert_eq!(
            wave_write_scope_violation(&wt, &wt, "src/storage.py", &["src".to_owned()]),
            None
        );
    }
}
