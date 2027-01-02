//! ToolProvider for Astmora Autonomy v3:
//! - Hub (`intelligence-hub`): `hub_queue`, `hub_evolve`, `hub_fitness`
//! - Specialist agents: `queue_suggest_long_term` (lets any agent file tech debt / follow-up tasks
//!   into its own `long_term` queue without breaking isolation)

use async_trait::async_trait;
use serde::Serialize;
use serde_json::{json, Value};

use astmora_core::{
    domain::{AgentConfig, HotSession, SessionKind, HUB_AGENT_ID},
    llm::ToolDefinition,
    runtime::{
        HubToolScope, ToolActivationPolicy, ToolContext, ToolExecutionOutput, ToolProvider,
        ToolSafetyClass,
    },
};

use super::{
    companion,
    evolution::{self, DirectGeneCommitInput},
    jobs::{EnqueueJobInput, JobFilter, JobLane, JobStatus},
    proposals::SubmitProposalInput,
    pump::AutonomyKernel,
    qa_sandbox::{def_sandbox_verify, exec_sandbox_verify_tool},
};

pub const AUTONOMY_TOOL_PROVIDER_ID: &str = "autonomy_v3";
pub const AUTONOMY_RUNTIME_HOOK_ID: &str = "autonomy-v3-runtime-hook";

/// Declares zero-tool execution planes for Autonomy background synthesis windows
/// (`bg-companion-*`, `bg-evolve-*`) without hardcoding session prefixes inside `astmora-core`.
pub struct AutonomyRuntimeHook;

#[async_trait]
impl astmora_core::runtime::RuntimeHook for AutonomyRuntimeHook {
    fn id(&self) -> &str {
        AUTONOMY_RUNTIME_HOOK_ID
    }

    fn session_plane_override(
        &self,
        agent: &AgentConfig,
        session: &astmora_core::domain::HotSession,
    ) -> Option<astmora_core::runtime::SessionPlaneOverride> {
        if !agent.is_hub || session.kind != SessionKind::Background {
            return None;
        }
        let is_zero_tool = matches!(
            session.capability.as_deref().map(str::trim),
            Some("companion_compose" | "hub_evolution")
        ) || session.id.starts_with("bg-companion-")
            || session.id.starts_with("bg-evolve-");
        is_zero_tool.then_some(astmora_core::runtime::SessionPlaneOverride::ZeroTools)
    }
}

pub struct AutonomyToolProvider {
    kernel: AutonomyKernel,
}

impl AutonomyToolProvider {
    pub fn new(kernel: AutonomyKernel) -> Self {
        Self { kernel }
    }
}

fn ok_val<T: Serialize>(v: &T) -> ToolExecutionOutput {
    ToolExecutionOutput::ok_json(serde_json::to_value(v).unwrap_or_else(|_| json!({})))
}

#[async_trait]
impl ToolProvider for AutonomyToolProvider {
    fn id(&self) -> &str {
        AUTONOMY_TOOL_PROVIDER_ID
    }

    fn tools_for_session(&self, agent: &AgentConfig, kind: SessionKind) -> Vec<ToolDefinition> {
        if matches!(kind, SessionKind::Review | SessionKind::Compact) {
            return Vec::new();
        }
        if agent.id == HUB_AGENT_ID {
            vec![
                def_hub_companion(),
                def_hub_queue(),
                def_hub_evolve(),
                def_hub_fitness(),
            ]
        } else {
            vec![def_queue_suggest_long_term(), def_sandbox_verify()]
        }
    }

    fn hub_tool_scope(&self, name: &str) -> Option<HubToolScope> {
        match name {
            "hub_companion" => {
                Some(HubToolScope::MAIN_DECISION | HubToolScope::FORK_ACTION | HubToolScope::OPS_BRAIN)
            }
            "hub_queue" => Some(HubToolScope::OPS_BRAIN | HubToolScope::GATEKEEPER),
            "hub_evolve" | "hub_fitness" => Some(HubToolScope::OPS_BRAIN),
            "queue_suggest_long_term" | "sandbox_verify" => Some(HubToolScope::NONE),
            _ => None,
        }
    }

    fn tool_activation_policy(
        &self,
        name: &str,
        agent: &AgentConfig,
        _session: &HotSession,
    ) -> Option<ToolActivationPolicy> {
        match name {
            "queue_suggest_long_term" | "sandbox_verify" if !agent.is_hub => {
                Some(ToolActivationPolicy::DeferredGroup {
                    group: "orchestration",
                    network_gated: false,
                })
            }
            "hub_companion" | "hub_queue" | "hub_evolve" | "hub_fitness" => {
                Some(ToolActivationPolicy::DeferredGroup {
                    group: "hub_admin",
                    network_gated: false,
                })
            }
            _ => None,
        }
    }

    fn classify_safety(&self, name: &str, arguments: &Value) -> ToolSafetyClass {
        if name == "hub_fitness" {
            return ToolSafetyClass::ReadOnlySpeculative;
        }
        // `sandbox_verify` spawns an arbitrary shell command; never allow mid-stream speculative
        // execution before the assistant turn completes and security gates evaluate it.
        if name == "sandbox_verify" {
            return ToolSafetyClass::ExclusiveSerial;
        }
        if name == "hub_evolve" {
            let act = arguments.get("action").and_then(Value::as_str).unwrap_or("");
            if matches!(
                act,
                "harvest_digest" | "scan_opportunities" | "inspect_session" | "list_genes" | "list_runs" | "list_proposals"
            ) {
                return ToolSafetyClass::ReadOnlySpeculative;
            }
        }
        if name == "hub_companion" {
            let act = arguments.get("action").and_then(Value::as_str).unwrap_or("");
            if matches!(
                act,
                "weather" | "memory_read" | "list_proposals" | "list_evolution_proposals"
            ) {
                return ToolSafetyClass::ReadOnlySpeculative;
            }
        }
        if name == "hub_queue" {
            let act = arguments
                .get("action")
                .and_then(Value::as_str)
                .unwrap_or("");
            if matches!(act, "list" | "get" | "stats") {
                return ToolSafetyClass::ReadOnlySpeculative;
            }
        }
        ToolSafetyClass::ExclusiveSerial
    }

    async fn execute(
        &self,
        ctx: &ToolContext,
        name: &str,
        arguments: &Value,
    ) -> Option<ToolExecutionOutput> {
        match name {
            "hub_companion" | "hub_queue" | "hub_evolve" | "hub_fitness" => {
                if ctx.agent.id != HUB_AGENT_ID {
                    return Some(ToolExecutionOutput::err(
                        "hub_* autonomy tools are restricted to intelligence-hub",
                    ));
                }
                let out = match name {
                    "hub_companion" => self.exec_hub_companion(ctx, arguments).await,
                    "hub_queue" => self.exec_hub_queue(ctx, arguments).await,
                    "hub_evolve" => self.exec_hub_evolve(arguments).await,
                    "hub_fitness" => self.exec_hub_fitness(arguments),
                    _ => unreachable!(),
                };
                Some(out)
            }
            "queue_suggest_long_term" => Some(self.exec_suggest_long_term(ctx, arguments)),
            "sandbox_verify" => Some(
                exec_sandbox_verify_tool(self.kernel.workspace_root(), ctx, arguments).await,
            ),
            _ => None,
        }
    }
}

impl AutonomyToolProvider {
    async fn exec_hub_queue(&self, ctx: &ToolContext, args: &Value) -> ToolExecutionOutput {
        let action = args
            .get("action")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();
        match action {
            "stats" => match self.kernel.jobs().stats() {
                Ok(s) => ok_val(&s),
                Err(e) => ToolExecutionOutput::err(e),
            },
            "get" => {
                let id = args.get("job_id").and_then(Value::as_str).unwrap_or("");
                match self.kernel.jobs().get(id) {
                    Ok(Some(j)) => ok_val(&j),
                    Ok(None) => ToolExecutionOutput::err(format!("job not found: {id}")),
                    Err(e) => ToolExecutionOutput::err(e),
                }
            }
            "list" => {
                let agent_id = args
                    .get("agent_id")
                    .and_then(Value::as_str)
                    .map(str::to_owned);
                let lane = args
                    .get("lane")
                    .and_then(Value::as_str)
                    .and_then(|s| JobLane::parse(s).ok());
                let status = args
                    .get("status")
                    .and_then(Value::as_str)
                    .map(JobStatus::parse);
                let limit = args
                    .get("limit")
                    .and_then(Value::as_u64)
                    .unwrap_or(20) as usize;
                match self.kernel.jobs().list(JobFilter {
                    agent_id,
                    lane,
                    status,
                    parent_job_id: None,
                    limit,
                }) {
                    Ok(rows) => ToolExecutionOutput::ok_json(json!({ "jobs": rows })),
                    Err(e) => ToolExecutionOutput::err(e),
                }
            }
            "enqueue" => {
                let mut input: EnqueueJobInput = match serde_json::from_value(args.clone()) {
                    Ok(i) => i,
                    Err(e) => return ToolExecutionOutput::err(format!("invalid enqueue args: {e}")),
                };
                if input
                    .work_dir
                    .as_deref()
                    .map(str::trim)
                    .is_none_or(str::is_empty)
                {
                    if let Ok(target_agent) = self.kernel.runtime().agents().get(&input.agent_id) {
                        let inferred = target_agent
                            .workspace
                            .as_deref()
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .or_else(|| {
                                target_agent
                                    .owned_projects
                                    .first()
                                    .map(String::as_str)
                                    .map(str::trim)
                                    .filter(|s| !s.is_empty())
                            });
                        if let Some(dir) = inferred {
                            input.work_dir = Some(dir.to_owned());
                        }
                    }
                }
                if ctx.session_id == astmora_core::domain::MAIN_SESSION_ID {
                    input.priority = Some(input.priority.map_or(80, |p| p.clamp(0, 100).max(75)));
                    if input
                        .source
                        .as_deref()
                        .map(str::trim)
                        .is_none_or(str::is_empty)
                    {
                        input.source = Some("hub_main".to_owned());
                    }
                }
                match self.kernel.jobs().enqueue(input) {
                    Ok(out) => ok_val(&out),
                    Err(e) => ToolExecutionOutput::err(e),
                }
            }
            "promote" => {
                let job_id = args.get("job_id").and_then(Value::as_str).unwrap_or("");
                let target_raw = args
                    .get("target_lane")
                    .or_else(|| args.get("lane"))
                    .and_then(Value::as_str)
                    .unwrap_or("immediate");
                let target_lane = match JobLane::parse(target_raw) {
                    Ok(l) => l,
                    Err(e) => return ToolExecutionOutput::err(e),
                };
                let spawn_child = args
                    .get("spawn_child")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let title = args.get("title").and_then(Value::as_str);
                let prompt = args.get("prompt").and_then(Value::as_str);
                let delay_secs = args.get("delay_secs").and_then(Value::as_i64);
                let priority = args.get("priority").and_then(Value::as_i64);
                let verify_spec = args.get("verify_spec").cloned();
                match self.kernel.jobs().promote(
                    job_id,
                    target_lane,
                    spawn_child,
                    title,
                    prompt,
                    delay_secs,
                    priority,
                    verify_spec,
                    "hub_strategy_promote",
                ) {
                    Ok(j) => ok_val(&j),
                    Err(e) => ToolExecutionOutput::err(e),
                }
            }
            "requeue_with_hint" => {
                let job_id = args.get("job_id").and_then(Value::as_str).unwrap_or("");
                let ops_hint = args.get("ops_hint").and_then(Value::as_str);
                let model_override = args.get("model_override").and_then(Value::as_str);
                let lane_raw = args
                    .get("lane")
                    .or_else(|| args.get("target_lane"))
                    .and_then(Value::as_str)
                    .unwrap_or("immediate");
                let target_lane = match JobLane::parse(lane_raw) {
                    Ok(l) => l,
                    Err(e) => return ToolExecutionOutput::err(e),
                };
                let delay_secs = args.get("delay_secs").and_then(Value::as_i64);
                let reset_attempts = args
                    .get("reset_attempts")
                    .and_then(Value::as_bool)
                    .unwrap_or(true);
                match self.kernel.jobs().requeue_with_hint(
                    job_id,
                    ops_hint,
                    model_override,
                    target_lane,
                    delay_secs,
                    reset_attempts,
                ) {
                    Ok(j) => ok_val(&j),
                    Err(e) => ToolExecutionOutput::err(e),
                }
            }
            "reprioritize" => {
                let job_id = args.get("job_id").and_then(Value::as_str).unwrap_or("");
                let priority = args.get("priority").and_then(Value::as_i64).unwrap_or(50);
                match self.kernel.jobs().reprioritize(job_id, priority) {
                    Ok(j) => ok_val(&j),
                    Err(e) => ToolExecutionOutput::err(e),
                }
            }
            "cancel" => {
                let job_id = args.get("job_id").and_then(Value::as_str).unwrap_or("");
                let reason = args
                    .get("reason")
                    .and_then(Value::as_str)
                    .unwrap_or("cancelled by hub");
                match self.kernel.cancel_job(job_id, reason) {
                    Ok(j) => ok_val(&j),
                    Err(e) => ToolExecutionOutput::err(e),
                }
            }
            other => ToolExecutionOutput::err(format!("unknown hub_queue action: {other}")),
        }
    }

    async fn exec_hub_evolve(&self, args: &Value) -> ToolExecutionOutput {
        let action = args
            .get("action")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();
        match action {
            "harvest_digest" => match evolution::harvest_evolution_digest(
                self.kernel.db(),
                self.kernel.jobs(),
                self.kernel.fitness(),
            ) {
                Ok(d) => ok_val(&d),
                Err(e) => ToolExecutionOutput::err(e),
            },
            "scan_opportunities" => match evolution::scan_proactive_opportunities(
                self.kernel.db(),
                self.kernel.jobs(),
                self.kernel.fitness(),
                self.kernel.proposals(),
            ) {
                Ok(d) => ok_val(&d),
                Err(e) => ToolExecutionOutput::err(e),
            },
            "inspect_session" => {
                let agent_id = args
                    .get("agent_id")
                    .or_else(|| args.get("target_agent_id"))
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let session_id = args
                    .get("session_id")
                    .or_else(|| args.get("window_id"))
                    .and_then(Value::as_str);
                let limit = args.get("limit").and_then(Value::as_u64).unwrap_or(24) as usize;
                match evolution::inspect_session_trace(
                    self.kernel.db(),
                    agent_id,
                    session_id,
                    limit,
                ) {
                    Ok(v) => ToolExecutionOutput::ok_json(v),
                    Err(e) => ToolExecutionOutput::err(e),
                }
            }
            "apply_gene" => {
                let input = DirectGeneCommitInput {
                    action: args
                        .get("action_kind")
                        .or_else(|| args.get("kind"))
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_owned(),
                    target_scope: args
                        .get("target_scope")
                        .and_then(Value::as_str)
                        .unwrap_or("global")
                        .to_owned(),
                    target_agent_id: args
                        .get("target_agent_id")
                        .or_else(|| args.get("agent_id"))
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_owned(),
                    work_dir: args
                        .get("work_dir")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_owned(),
                    title: args
                        .get("title")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_owned(),
                    summary: args
                        .get("summary")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_owned(),
                    content_markdown: args
                        .get("content_markdown")
                        .or_else(|| args.get("content"))
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_owned(),
                    guide_op: args
                        .get("guide_op")
                        .and_then(Value::as_str)
                        .unwrap_or("add")
                        .to_owned(),
                    match_pattern: args
                        .get("match_pattern")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_owned(),
                    compact_clauses: args
                        .get("compact_clauses")
                        .and_then(Value::as_array)
                        .map(|arr| {
                            arr.iter()
                                .filter_map(|v| v.as_str().map(ToOwned::to_owned))
                                .collect()
                        })
                        .unwrap_or_default(),
                    tags: args
                        .get("tags")
                        .and_then(Value::as_array)
                        .map(|arr| {
                            arr.iter()
                                .filter_map(|v| v.as_str().map(ToOwned::to_owned))
                                .collect()
                        })
                        .unwrap_or_default(),
                    reasoning: args
                        .get("reasoning")
                        .or_else(|| args.get("reason"))
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_owned(),
                    source_job_ids: args
                        .get("source_job_ids")
                        .and_then(Value::as_array)
                        .map(|arr| {
                            arr.iter()
                                .filter_map(|v| v.as_str().map(ToOwned::to_owned))
                                .collect()
                        })
                        .unwrap_or_default(),
                    bypass_cooldown: args
                        .get("bypass_cooldown")
                        .and_then(Value::as_bool)
                        .unwrap_or(false),
                    trigger_reason: args
                        .get("trigger_reason")
                        .and_then(Value::as_str)
                        .unwrap_or("backbrain_dynamic_decision")
                        .to_owned(),
                };
                match evolution::commit_direct_gene_from_backbrain(
                    self.kernel.db(),
                    self.kernel.jobs(),
                    self.kernel.fitness(),
                    self.kernel.runtime(),
                    self.kernel.experiences(),
                    input,
                    self.kernel.evolution_mode(),
                )
                .await
                {
                    Ok(r) => ok_val(&r),
                    Err(e) => ToolExecutionOutput::err(e),
                }
            }
            "submit_proposal" => {
                let input = SubmitProposalInput {
                    category: args.get("category").and_then(Value::as_str).map(str::to_owned),
                    title: args
                        .get("title")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_owned(),
                    summary: args.get("summary").and_then(Value::as_str).map(str::to_owned),
                    evidence_markdown: args
                        .get("evidence_markdown")
                        .or_else(|| args.get("evidence"))
                        .and_then(Value::as_str)
                        .map(str::to_owned),
                    action_plan: args
                        .get("action_plan")
                        .or_else(|| args.get("prompt"))
                        .and_then(Value::as_str)
                        .map(str::to_owned),
                    target_agent_id: args
                        .get("target_agent_id")
                        .or_else(|| args.get("agent_id"))
                        .and_then(Value::as_str)
                        .map(str::to_owned),
                    work_dir: args.get("work_dir").and_then(Value::as_str).map(str::to_owned),
                    expected_benefit: args
                        .get("expected_benefit")
                        .and_then(Value::as_str)
                        .map(str::to_owned),
                    risk_level: args
                        .get("risk_level")
                        .and_then(Value::as_str)
                        .map(str::to_owned),
                    source_brain: args
                        .get("source_brain")
                        .and_then(Value::as_str)
                        .map(str::to_owned),
                    dedup_key: args.get("dedup_key").and_then(Value::as_str).map(str::to_owned),
                    supersedes_gene_id: args
                        .get("supersedes_gene_id")
                        .and_then(Value::as_str)
                        .map(str::to_owned),
                };
                match self.kernel.submit_proposal(input) {
                    Ok((proposal, deduped)) => ToolExecutionOutput::ok_json(json!({
                        "ok": true,
                        "deduped": deduped,
                        "proposal": proposal,
                    })),
                    Err(e) => ToolExecutionOutput::err(e),
                }
            }
            "verify_proposal" => {
                let proposal_id = args
                    .get("proposal_id")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let verified = args
                    .get("verified")
                    .and_then(Value::as_bool)
                    .unwrap_or(true);
                let note = args.get("note").and_then(Value::as_str);
                match self.kernel.proposals().verify(proposal_id, verified, note) {
                    Ok(p) => ok_val(&p),
                    Err(e) => ToolExecutionOutput::err(e),
                }
            }
            "list_proposals" => {
                let status = args.get("status").and_then(Value::as_str);
                let limit = args.get("limit").and_then(Value::as_u64).unwrap_or(20) as usize;
                match self.kernel.proposals().list(status, limit) {
                    Ok(rows) => ToolExecutionOutput::ok_json(json!({ "proposals": rows })),
                    Err(e) => ToolExecutionOutput::err(e),
                }
            }
            "dismiss_proposal" => {
                let proposal_id = args
                    .get("proposal_id")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let defer = args.get("defer").and_then(Value::as_bool).unwrap_or(false);
                let note = args.get("note").and_then(Value::as_str);
                match self.kernel.proposals().dismiss(proposal_id, defer, note) {
                    Ok(p) => ok_val(&p),
                    Err(e) => ToolExecutionOutput::err(e),
                }
            }
            "advance_watermarks" => {
                let max_span = args
                    .get("max_span_id")
                    .and_then(Value::as_i64)
                    .unwrap_or(0);
                let max_chat = args
                    .get("max_chat_seq")
                    .and_then(Value::as_i64)
                    .unwrap_or(0);
                let golden_ids: Vec<String> = args
                    .get("golden_job_ids")
                    .and_then(Value::as_array)
                    .map(|arr| {
                        arr.iter()
                            .filter_map(|v| v.as_str().map(ToOwned::to_owned))
                            .collect()
                    })
                    .unwrap_or_default();
                match evolution::advance_evolution_watermarks(
                    self.kernel.db(),
                    self.kernel.jobs(),
                    max_span,
                    max_chat,
                    &golden_ids,
                ) {
                    Ok(()) => ToolExecutionOutput::ok_json(json!({
                        "ok": true,
                        "advanced_span_id": max_span,
                        "advanced_chat_seq": max_chat,
                        "harvested_golden_count": golden_ids.len(),
                    })),
                    Err(e) => ToolExecutionOutput::err(e),
                }
            }
            "run_cycle" => {
                let reason = args
                    .get("reason")
                    .and_then(Value::as_str)
                    .unwrap_or("hub_tool_triggered");
                match self.kernel.run_evolution_cycle(reason).await {
                    Ok(r) => ok_val(&r),
                    Err(e) => ToolExecutionOutput::err(e),
                }
            }
            "list_genes" => {
                let status = args.get("status").and_then(Value::as_str);
                let limit = args.get("limit").and_then(Value::as_u64).unwrap_or(30) as usize;
                match self.kernel.fitness().list_genes(status, limit) {
                    Ok(rows) => ToolExecutionOutput::ok_json(json!({ "genes": rows })),
                    Err(e) => ToolExecutionOutput::err(e),
                }
            }
            "list_runs" => {
                let limit = args.get("limit").and_then(Value::as_u64).unwrap_or(20) as usize;
                match evolution::list_evolution_runs(self.kernel.db(), limit) {
                    Ok(rows) => ToolExecutionOutput::ok_json(json!({ "runs": rows })),
                    Err(e) => ToolExecutionOutput::err(e),
                }
            }
            "rollback_gene" => {
                let gene_id = args.get("gene_id").and_then(Value::as_str).unwrap_or("");
                match self.kernel.fitness().rollback_gene(
                    gene_id,
                    self.kernel.runtime(),
                    self.kernel.experiences(),
                ) {
                    Ok(g) => ok_val(&g),
                    Err(e) => ToolExecutionOutput::err(e),
                }
            }
            other => ToolExecutionOutput::err(format!("unknown hub_evolve action: {other}")),
        }
    }

    async fn exec_hub_companion(&self, ctx: &ToolContext, args: &Value) -> ToolExecutionOutput {
        let action = args
            .get("action")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();
        match action {
            "weather" => {
                let city = args.get("city").and_then(Value::as_str);
                match companion::fetch_live_weather(
                    self.kernel.http_client(),
                    city,
                    self.kernel.workspace_root(),
                )
                .await
                {
                    Ok(report) => ok_val(&report),
                    Err(e) => ToolExecutionOutput::err(e),
                }
            }
            "memory_read" => {
                let content = companion::read_companion_memory(self.kernel.workspace_root());
                let path = companion::companion_memory_path(self.kernel.workspace_root());
                ToolExecutionOutput::ok_json(json!({
                    "path": path.to_string_lossy(),
                    "content": content,
                }))
            }
            "memory_update" => {
                if let Some(full) = args
                    .get("content")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    match companion::write_companion_memory(self.kernel.workspace_root(), full) {
                        Ok(path) => ToolExecutionOutput::ok_json(json!({
                            "ok": true,
                            "mode": "overwrite",
                            "path": path.to_string_lossy(),
                        })),
                        Err(e) => ToolExecutionOutput::err(e),
                    }
                } else if let Some(note) = args.get("note").and_then(Value::as_str) {
                    match companion::append_companion_memory_note(
                        self.kernel.workspace_root(),
                        note,
                    ) {
                        Ok(path) => ToolExecutionOutput::ok_json(json!({
                            "ok": true,
                            "mode": "append",
                            "path": path.to_string_lossy(),
                        })),
                        Err(e) => ToolExecutionOutput::err(e),
                    }
                } else {
                    ToolExecutionOutput::err("either `note` (append) or `content` (overwrite) is required")
                }
            }
            "propose" => {
                let agent_id = args
                    .get("agent_id")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim();
                let title = args
                    .get("title")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim();
                let prompt = args
                    .get("prompt")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim();
                if agent_id.is_empty() || title.is_empty() || prompt.is_empty() {
                    return ToolExecutionOutput::err(
                        "agent_id, title, and prompt are required for propose",
                    );
                }
                let input = EnqueueJobInput {
                    agent_id: agent_id.to_owned(),
                    lane: Some("long_term".to_owned()),
                    title: title.to_owned(),
                    prompt: prompt.to_owned(),
                    priority: args.get("priority").and_then(Value::as_i64),
                    work_dir: args
                        .get("work_dir")
                        .and_then(Value::as_str)
                        .map(str::to_owned),
                    dedup_key: args
                        .get("dedup_key")
                        .and_then(Value::as_str)
                        .map(str::to_owned),
                    verify_spec: args.get("verify_spec").cloned(),
                    source: Some("hub_proposal".to_owned()),
                    ..Default::default()
                };
                match self.kernel.jobs().enqueue(input) {
                    Ok(out) => {
                        // Hold in `blocked` status until boss explicitly authorizes!
                        if let Ok(conn) = self.kernel.db().lock() {
                            let _ = conn.execute(
                                "UPDATE jobs SET status = 'blocked' WHERE id = ?1",
                                rusqlite::params![out.job.id],
                            );
                        }
                        let updated = self
                            .kernel
                            .jobs()
                            .get(&out.job.id)
                            .ok()
                            .flatten()
                            .unwrap_or(out.job);
                        ToolExecutionOutput::ok_json(json!({
                            "ok": true,
                            "awaiting_boss_authorization": true,
                            "proposal": updated,
                        }))
                    }
                    Err(e) => ToolExecutionOutput::err(e),
                }
            }
            "list_proposals" => {
                let rows = self
                    .kernel
                    .jobs()
                    .list(JobFilter {
                        lane: Some(JobLane::LongTerm),
                        status: Some(JobStatus::Blocked),
                        limit: 20,
                        ..Default::default()
                    })
                    .unwrap_or_default();
                ToolExecutionOutput::ok_json(json!({
                    "count": rows.len(),
                    "proposals": rows,
                }))
            }
            "authorize" => {
                let allowed_principal = (ctx.session_id == astmora_core::domain::MAIN_SESSION_ID
                    && ctx.session_kind == SessionKind::Main)
                    || ((ctx.session_id == astmora_core::domain::BRAIN_OPS_SESSION_ID
                        || astmora_core::domain::is_live_branch_session_id(&ctx.session_id))
                        && ctx.session_kind == SessionKind::Background);
                if !allowed_principal {
                    return ToolExecutionOutput::err(
                        "hub_companion(action=\"authorize\") is restricted to intelligence-hub main or brain-ops session",
                    );
                }
                let job_id = args
                    .get("job_id")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim();
                if job_id.is_empty() {
                    return ToolExecutionOutput::err("job_id is required for authorize");
                }
                let updated_rows = match self.kernel.db().lock() {
                    Ok(conn) => conn
                        .execute(
                            "UPDATE jobs
                             SET lane = 'immediate', status = 'queued', source = 'hub_authorized',
                                 priority = MAX(priority, 75), updated_at = ?2
                             WHERE id = ?1 AND status = 'blocked'",
                            rusqlite::params![job_id, chrono::Utc::now().to_rfc3339()],
                        )
                        .unwrap_or(0),
                    Err(_) => {
                        return ToolExecutionOutput::err("autonomy sqlite lock poisoned");
                    }
                };
                if updated_rows == 0 {
                    return match self.kernel.jobs().get(job_id) {
                        Ok(Some(existing)) => ToolExecutionOutput::err(format!(
                            "cannot authorize job `{job_id}`: expected status `blocked`, found `{}`",
                            existing.status.as_str()
                        )),
                        Ok(None) => {
                            ToolExecutionOutput::err(format!("proposal job not found: {job_id}"))
                        }
                        Err(e) => ToolExecutionOutput::err(e),
                    };
                }
                match self.kernel.jobs().get(job_id) {
                    Ok(Some(job)) => ToolExecutionOutput::ok_json(json!({
                        "ok": true,
                        "authorized": true,
                        "job": job,
                    })),
                    Ok(None) => ToolExecutionOutput::err(format!("proposal job not found: {job_id}")),
                    Err(e) => ToolExecutionOutput::err(e),
                }
            }
            "list_evolution_proposals" => {
                let status = args
                    .get("status")
                    .and_then(Value::as_str)
                    .or(Some("pending"));
                let limit = args.get("limit").and_then(Value::as_u64).unwrap_or(15) as usize;
                match self.kernel.proposals().list(status, limit) {
                    Ok(rows) => ToolExecutionOutput::ok_json(json!({
                        "count": rows.len(),
                        "proposals": rows,
                    })),
                    Err(e) => ToolExecutionOutput::err(e),
                }
            }
            "approve_evolution_proposal" => {
                let allowed_principal = (ctx.session_id == astmora_core::domain::MAIN_SESSION_ID
                    && ctx.session_kind == SessionKind::Main)
                    || ((ctx.session_id == astmora_core::domain::BRAIN_OPS_SESSION_ID
                        || astmora_core::domain::is_live_branch_session_id(&ctx.session_id))
                        && ctx.session_kind == SessionKind::Background);
                if !allowed_principal {
                    return ToolExecutionOutput::err(
                        "hub_companion(action=\"approve_evolution_proposal\") is restricted to intelligence-hub main or brain-ops session",
                    );
                }
                let proposal_id = args
                    .get("proposal_id")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim();
                if proposal_id.is_empty() {
                    return ToolExecutionOutput::err("proposal_id is required");
                }
                let note = args.get("note").and_then(Value::as_str);
                match self.kernel.approve_proposal(proposal_id, note) {
                    Ok((proposal, job)) => ToolExecutionOutput::ok_json(json!({
                        "ok": true,
                        "proposal": proposal,
                        "job": job,
                    })),
                    Err(e) => ToolExecutionOutput::err(e),
                }
            }
            "dismiss_evolution_proposal" => {
                let proposal_id = args
                    .get("proposal_id")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim();
                if proposal_id.is_empty() {
                    return ToolExecutionOutput::err("proposal_id is required");
                }
                let defer = args.get("defer").and_then(Value::as_bool).unwrap_or(false);
                let note = args.get("note").and_then(Value::as_str);
                match self.kernel.proposals().dismiss(proposal_id, defer, note) {
                    Ok(proposal) => ToolExecutionOutput::ok_json(json!({
                        "ok": true,
                        "proposal": proposal,
                    })),
                    Err(e) => ToolExecutionOutput::err(e),
                }
            }
            other => ToolExecutionOutput::err(format!("unknown hub_companion action: {other}")),
        }
    }

    fn exec_hub_fitness(&self, args: &Value) -> ToolExecutionOutput {
        let action = args
            .get("action")
            .and_then(Value::as_str)
            .unwrap_or("snapshot")
            .trim();
        match action {
            "snapshot" => {
                let sensor = self.kernel.sensor_snapshot();
                let fitness = self.kernel.daily_fitness().ok();
                ToolExecutionOutput::ok_json(json!({
                    "sensor": sensor,
                    "today_fitness": fitness,
                }))
            }
            "history" => {
                let days = args.get("days").and_then(Value::as_u64).unwrap_or(14) as usize;
                match self.kernel.fitness().list_fitness_history(days) {
                    Ok(rows) => ToolExecutionOutput::ok_json(json!({ "history": rows })),
                    Err(e) => ToolExecutionOutput::err(e),
                }
            }
            other => ToolExecutionOutput::err(format!("unknown hub_fitness action: {other}")),
        }
    }

    fn exec_suggest_long_term(&self, ctx: &ToolContext, args: &Value) -> ToolExecutionOutput {
        let title = args
            .get("title")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();
        let prompt = args
            .get("prompt")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();
        if title.is_empty() || prompt.is_empty() {
            return ToolExecutionOutput::err("title and prompt are required");
        }
        let input = EnqueueJobInput {
            agent_id: ctx.agent.id.clone(),
            lane: Some("long_term".to_owned()),
            title: title.to_owned(),
            prompt: prompt.to_owned(),
            priority: args
                .get("priority")
                .and_then(Value::as_i64)
                .map(|p| p.clamp(1, 60)),
            work_dir: args
                .get("work_dir")
                .and_then(Value::as_str)
                .map(str::to_owned),
            dedup_key: args
                .get("dedup_key")
                .and_then(Value::as_str)
                .map(str::to_owned),
            verify_spec: args.get("verify_spec").cloned(),
            source: Some(format!("agent_suggest:{}", ctx.agent.id)),
            ..Default::default()
        };
        match self.kernel.jobs().enqueue(input) {
            Ok(out) => ok_val(&out),
            Err(e) => ToolExecutionOutput::err(e),
        }
    }
}

fn def_hub_companion() -> ToolDefinition {
    ToolDefinition {
        name: "hub_companion".into(),
        description: "Companion toolkit: live weather, COMPANION_MEMORY read/update, owner job proposals (`propose`/`list_proposals`/`authorize`), and back-brain evolution proposals (`list/approve/dismiss_evolution_proposal`).".into(),
        parameters: json!({
            "type": "object",
            "properties": {
                "action": {
                    "type": "string",
                    "enum": [
                        "weather", "memory_read", "memory_update",
                        "propose", "list_proposals", "authorize",
                        "list_evolution_proposals", "approve_evolution_proposal", "dismiss_evolution_proposal"
                    ]
                },
                "city": { "type": "string" },
                "note": { "type": "string" },
                "content": { "type": "string" },
                "job_id": { "type": "string" },
                "proposal_id": { "type": "string" },
                "status": { "type": "string" },
                "defer": { "type": "boolean" },
                "limit": { "type": "integer" },
                "agent_id": { "type": "string" },
                "title": { "type": "string" },
                "prompt": { "type": "string" },
                "priority": { "type": "integer" },
                "work_dir": { "type": "string" },
                "dedup_key": { "type": "string" },
                "verify_spec": { "type": "object" }
            },
            "required": ["action"]
        }),
    }
}

fn def_hub_queue() -> ToolDefinition {
    ToolDefinition {
        name: "hub_queue".into(),
        description: "Manage 3-lane agent job queues (`immediate`|`scheduled`|`long_term`): enqueue/list/get/stats/promote/requeue_with_hint/reprioritize/cancel. `verify_spec` must be tagged enum with `type`: shell_cmd|http_check|file_exists|peer_verify|all|none.".into(),
        parameters: json!({
            "type": "object",
            "properties": {
                "action": { "type": "string", "enum": ["stats", "list", "get", "enqueue", "promote", "requeue_with_hint", "reprioritize", "cancel"] },
                "job_id": { "type": "string" },
                "agent_id": { "type": "string" },
                "lane": { "type": "string", "enum": ["immediate", "scheduled", "long_term"] },
                "target_lane": { "type": "string", "enum": ["immediate", "scheduled", "long_term"] },
                "spawn_child": { "type": "boolean" },
                "status": { "type": "string" },
                "title": { "type": "string" },
                "prompt": { "type": "string" },
                "priority": { "type": "integer" },
                "work_dir": { "type": "string" },
                "concurrency_key": { "type": "string" },
                "dedup_key": { "type": "string" },
                "run_at": { "type": "string" },
                "delay_secs": { "type": "integer" },
                "cron_expr": { "type": "string" },
                "verify_spec": { "type": "object", "description": "Tagged enum `{type: shell_cmd|http_check|file_exists|peer_verify|all|none, ...}`." },
                "ops_hint": { "type": "string" },
                "model_override": { "type": "string" },
                "reset_attempts": { "type": "boolean" },
                "reason": { "type": "string" },
                "limit": { "type": "integer" }
            },
            "required": ["action"]
        }),
    }
}

fn def_hub_evolve() -> ToolDefinition {
    ToolDefinition {
        name: "hub_evolve".into(),
        description: "Operate the Back-Brain Dynamic Evolution Engine: scan_opportunities (0-Token multi-dimensional scan), inspect_session (deep trace & chat drilldown), apply_gene (commit guide_clause/memory_rule/sop_card/plugin_evolve/code_job with rollback snapshot & fitness tracking), submit_proposal (file structured construction/improvement suggestion for owner approval, optionally linking supersedes_gene_id to auto-retire a temporary L1 patch once executed), verify_proposal (close post-delivery outcome loop on executed proposals), list_proposals, dismiss_proposal, advance_watermarks, harvest_digest, run_cycle, list_genes, list_runs, rollback_gene.".into(),
        parameters: json!({
            "type": "object",
            "properties": {
                "action": {
                    "type": "string",
                    "enum": [
                        "scan_opportunities",
                        "inspect_session",
                        "apply_gene",
                        "submit_proposal",
                        "verify_proposal",
                        "list_proposals",
                        "dismiss_proposal",
                        "advance_watermarks",
                        "harvest_digest",
                        "run_cycle",
                        "list_genes",
                        "list_runs",
                        "rollback_gene"
                    ]
                },
                "action_kind": { "type": "string", "description": "For apply_gene: guide_clause | memory_rule | sop_card | plugin_evolve | code_job" },
                "target_scope": { "type": "string", "description": "For apply_gene: global | agent:<id> | domain:<slug>" },
                "target_agent_id": { "type": "string" },
                "agent_id": { "type": "string" },
                "session_id": { "type": "string" },
                "category": { "type": "string", "description": "For submit_proposal: new_plugin | new_skill | code_refactor | workflow_automation | architecture | guide_tuning | experience_cleanup | improvement" },
                "title": { "type": "string" },
                "summary": { "type": "string" },
                "content_markdown": { "type": "string" },
                "evidence_markdown": { "type": "string" },
                "action_plan": { "type": "string" },
                "expected_benefit": { "type": "string" },
                "risk_level": { "type": "string", "enum": ["low", "medium", "high"] },
                "guide_op": { "type": "string", "enum": ["add", "replace", "remove", "compact"] },
                "match_pattern": { "type": "string" },
                "compact_clauses": { "type": "array", "items": { "type": "string" } },
                "tags": { "type": "array", "items": { "type": "string" } },
                "work_dir": { "type": "string" },
                "dedup_key": { "type": "string" },
                "supersedes_gene_id": { "type": "string", "description": "Optional temporary L1 gene_id to auto-retire once this root-cause proposal executes successfully" },
                "proposal_id": { "type": "string" },
                "verified": { "type": "boolean", "description": "For verify_proposal: true if post-delivery metrics/traces confirmed expected benefit, false otherwise" },
                "defer": { "type": "boolean" },
                "note": { "type": "string" },
                "reasoning": { "type": "string" },
                "reason": { "type": "string" },
                "status": { "type": "string" },
                "gene_id": { "type": "string" },
                "max_span_id": { "type": "integer" },
                "max_chat_seq": { "type": "integer" },
                "golden_job_ids": { "type": "array", "items": { "type": "string" } },
                "source_job_ids": { "type": "array", "items": { "type": "string" } },
                "bypass_cooldown": { "type": "boolean" },
                "limit": { "type": "integer" }
            },
            "required": ["action"]
        }),
    }
}

fn def_hub_fitness() -> ToolDefinition {
    ToolDefinition {
        name: "hub_fitness".into(),
        description: "Inspect real-time homeostasis sensor state (EnergyState, queue health) and the 5-metric daily Fitness Scoreboard (first_pass_rate, self_heal_rate, friction_rate, learning_roi).".into(),
        parameters: json!({
            "type": "object",
            "properties": {
                "action": { "type": "string", "enum": ["snapshot", "history"] },
                "days": { "type": "integer" }
            }
        }),
    }
}

fn def_queue_suggest_long_term() -> ToolDefinition {
    ToolDefinition {
        name: "queue_suggest_long_term".into(),
        description: "Record a discovered tech-debt item or follow-up engineering improvement into this agent's long_term queue for `brain-ops` to schedule when idle.".into(),
        parameters: json!({
            "type": "object",
            "properties": {
                "title": { "type": "string" },
                "prompt": { "type": "string" },
                "priority": { "type": "integer" },
                "work_dir": { "type": "string" },
                "dedup_key": { "type": "string" },
                "verify_spec": { "type": "object" }
            },
            "required": ["title", "prompt"]
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;
    use std::sync::Arc;
    use tempfile::tempdir;

    #[tokio::test]
    async fn hub_queue_enqueue_autofills_work_dir_and_prioritizes_main_over_background() {
        let dir = tempdir().unwrap();
        let ws_root = dir.path().to_path_buf();
        let data_dir = dir.path().join(".data");
        let paths = astmora_core::domain::DataPaths::from_data_dir(data_dir.clone());
        let shared_db = astmora_core::domain::open_shared_in_memory().unwrap();

        let agents = astmora_core::domain::AgentStore::new(paths.clone());
        agents.ensure_hub_bootstrapped().unwrap();
        let mut eng = AgentConfig::default_hub();
        eng.id = "eng-a".into();
        eng.name = "eng-a".into();
        eng.is_hub = false;
        eng.workspace = Some("/tmp/eng-a-ws".into());
        agents.create(eng).unwrap();

        let runtime = astmora_core::runtime::Runtime::from_llm_hub(
            &astmora_core::llm::LlmHub::new(
                Arc::new(
                    astmora_core::llm::ApiLlmClient::new(
                        Some(astmora_core::llm::LlmStore::open_in_memory().unwrap()),
                        "mock",
                    )
                    .unwrap(),
                ),
                astmora_core::llm::AcpRuntime::default(),
            ),
            agents,
            astmora_core::domain::SessionStore::new(paths.clone()),
            astmora_core::domain::ArchiveStore::from_shared(shared_db.clone()).unwrap(),
            astmora_core::memory::MemoryStore::from_shared(paths.clone(), shared_db.clone())
                .unwrap(),
            astmora_core::domain::HubTaskStore::from_shared(paths.clone(), shared_db.clone())
                .unwrap(),
            astmora_core::domain::ScheduleStore::from_shared(shared_db.clone()).unwrap(),
            astmora_core::domain::CollabStore::from_shared(shared_db.clone()).unwrap(),
            astmora_core::capability::CapabilityRegistry::new(ws_root.join("caps")),
            astmora_core::runtime::CompactPolicy::default(),
            "mock",
        );
        let bus = crate::bus::AttentionBus::from_shared(shared_db.clone()).unwrap();
        let lib = crate::library::LibraryEngine::open_with_llm(
            data_dir,
            ws_root.clone(),
            runtime.memory().clone(),
            runtime.memory_embedder(),
            false,
            None,
        )
        .unwrap();
        let kernel = AutonomyKernel::open(
            shared_db,
            runtime.clone(),
            lib.state().experiences.clone(),
            bus,
            ws_root.clone(),
        )
        .unwrap();
        let provider = AutonomyToolProvider::new(kernel.clone());

        let hub_agent = runtime.agents().get(HUB_AGENT_ID).unwrap();
        let bg_ctx = ToolContext {
            agent: hub_agent.clone(),
            session_id: astmora_core::domain::BRAIN_OPS_SESSION_ID.to_owned(),
            session_kind: SessionKind::Background,
            base_cwd: ws_root.clone(),
            workspace_root: ws_root.clone(),
            origin_device: None,
        };
        let bg_out = provider
            .execute(
                &bg_ctx,
                "hub_queue",
                &json!({
                    "action": "enqueue",
                    "agent_id": "eng-a",
                    "title": "Background autonomy job",
                    "prompt": "do background cleanup",
                    "priority": 40
                }),
            )
            .await
            .unwrap();
        assert!(bg_out.ok, "{}", bg_out.content);

        let main_ctx = ToolContext {
            agent: hub_agent,
            session_id: astmora_core::domain::MAIN_SESSION_ID.to_owned(),
            session_kind: SessionKind::Main,
            base_cwd: ws_root.clone(),
            workspace_root: ws_root,
            origin_device: None,
        };
        let main_out = provider
            .execute(
                &main_ctx,
                "hub_queue",
                &json!({
                    "action": "enqueue",
                    "agent_id": "eng-a",
                    "title": "Urgent fix",
                    "prompt": "Fix now"
                }),
            )
            .await
            .unwrap();
        assert!(main_out.ok, "{}", main_out.content);
        let payload: Value = serde_json::from_str(&main_out.content).unwrap();
        assert_eq!(payload["job"]["work_dir"], "/tmp/eng-a-ws");
        assert_eq!(payload["job"]["source"], "hub_main");
        assert!(
            payload["job"]["priority"].as_i64().unwrap_or(0) >= 75,
            "main dispatch must receive interactive priority >= 75: {}",
            payload["job"]
        );

        let claimed = kernel
            .jobs()
            .claim_next_runnable(&HashSet::new(), &HashSet::new())
            .unwrap()
            .unwrap();
        assert_eq!(claimed.title, "Urgent fix");

        // `hub_companion(action="authorize")` must ONLY promote `blocked` proposals and never
        // resurrect `done` or `running` jobs.
        kernel.jobs().mark_done(&claimed.id, "ok").unwrap();
        let resurrect = provider
            .execute(
                &main_ctx,
                "hub_companion",
                &json!({ "action": "authorize", "job_id": claimed.id }),
            )
            .await
            .unwrap();
        assert!(
            !resurrect.ok,
            "authorize must reject non-blocked job: {}",
            resurrect.content
        );
        let still_done = kernel.jobs().get(&claimed.id).unwrap().unwrap();
        assert_eq!(still_done.status, JobStatus::Done);

        let proposed = provider
            .execute(
                &main_ctx,
                "hub_companion",
                &json!({
                    "action": "propose",
                    "agent_id": "eng-a",
                    "title": "Refactor cache",
                    "prompt": "Clean up cache invalidation"
                }),
            )
            .await
            .unwrap();
        assert!(proposed.ok, "{}", proposed.content);
        let prop_val: Value = serde_json::from_str(&proposed.content).unwrap();
        let prop_id = prop_val["proposal"]["id"].as_str().unwrap().to_owned();

        // Worker forks (even `role:action`, which mounts `hub_companion` for weather/notes/propose)
        // must NEVER be allowed to self-authorize blocked proposals without boss confirmation in `main`.
        let action_fork_ctx = ToolContext {
            agent: main_ctx.agent.clone(),
            session_id: "fork-action-001".to_owned(),
            session_kind: SessionKind::Fork,
            base_cwd: main_ctx.base_cwd.clone(),
            workspace_root: main_ctx.workspace_root.clone(),
            origin_device: None,
        };
        let fork_auth = provider
            .execute(
                &action_fork_ctx,
                "hub_companion",
                &json!({ "action": "authorize", "job_id": prop_id }),
            )
            .await
            .unwrap();
        assert!(
            !fork_auth.ok,
            "fork must not self-authorize blocked proposals: {}",
            fork_auth.content
        );
        assert_eq!(
            kernel.jobs().get(&prop_id).unwrap().unwrap().status,
            JobStatus::Blocked
        );

        let auth = provider
            .execute(
                &main_ctx,
                "hub_companion",
                &json!({ "action": "authorize", "job_id": prop_id }),
            )
            .await
            .unwrap();
        assert!(auth.ok, "{}", auth.content);
        let auth_job = kernel.jobs().get(&prop_id).unwrap().unwrap();
        assert_eq!(auth_job.lane, JobLane::Immediate);
        assert_eq!(auth_job.status, JobStatus::Queued);

        // Guard: every hub-facing autonomy tool declares an explicit HubToolScope and stays
        // isolated from General worker forks.
        let hub = AgentConfig::default_hub();
        for def in provider.tools_for_session(&hub, SessionKind::Main) {
            let scope = provider
                .hub_tool_scope(&def.name)
                .unwrap_or_else(|| panic!("autonomy tool `{}` missing hub_tool_scope", def.name));
            assert!(
                !scope.contains(HubToolScope::FORK_GENERAL),
                "autonomy hub tool `{}` must not leak into FORK_GENERAL",
                def.name
            );
        }
    }
}
