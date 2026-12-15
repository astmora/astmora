//! ToolProvider for Astmora Autonomy v3:
//! - Hub (`intelligence-hub`): `hub_queue`, `hub_evolve`, `hub_fitness`
//! - Specialist agents: `queue_suggest_long_term` (lets any agent file tech debt / follow-up tasks
//!   into its own `long_term` queue without breaking isolation)

use async_trait::async_trait;
use serde::Serialize;
use serde_json::{json, Value};

use astmora_core::{
    domain::{AgentConfig, SessionKind, HUB_AGENT_ID},
    llm::ToolDefinition,
    runtime::{HubToolScope, ToolContext, ToolExecutionOutput, ToolProvider, ToolSafetyClass},
};

use super::{
    companion,
    evolution,
    jobs::{EnqueueJobInput, JobFilter, JobLane, JobStatus},
    pump::AutonomyKernel,
};

pub const AUTONOMY_TOOL_PROVIDER_ID: &str = "autonomy_v3";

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
            vec![def_queue_suggest_long_term()]
        }
    }

    fn hub_tool_scope(&self, name: &str) -> Option<HubToolScope> {
        match name {
            "hub_companion" => Some(HubToolScope::MAIN_DECISION | HubToolScope::FORK_ACTION),
            "hub_queue" => {
                Some(HubToolScope::MAIN_DECISION | HubToolScope::OPS_BRAIN | HubToolScope::GATEKEEPER)
            }
            "hub_evolve" | "hub_fitness" => Some(HubToolScope::OPS_BRAIN),
            _ => None,
        }
    }

    fn classify_safety(&self, name: &str, arguments: &Value) -> ToolSafetyClass {
        if name == "hub_fitness" {
            return ToolSafetyClass::ReadOnlySpeculative;
        }
        if name == "hub_companion" {
            let act = arguments.get("action").and_then(Value::as_str).unwrap_or("");
            if matches!(act, "weather" | "memory_read" | "list_proposals") {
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
                if ctx.session_id != astmora_core::domain::MAIN_SESSION_ID
                    || ctx.session_kind != SessionKind::Main
                {
                    return ToolExecutionOutput::err(
                        "hub_companion(action=\"authorize\") is restricted to intelligence-hub main session",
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
        description: "Shaniu (傻妞) companion toolkit for intelligence-hub: fetch real-time live weather (`weather`), read/update warm companion memory (`memory_read`, `memory_update`), save boss-approval proposals (`propose`, `list_proposals`), and immediately dispatch an approved proposal to the specialist queue (`authorize`).".into(),
        parameters: json!({
            "type": "object",
            "properties": {
                "action": {
                    "type": "string",
                    "enum": ["weather", "memory_read", "memory_update", "propose", "list_proposals", "authorize"]
                },
                "city": { "type": "string", "description": "City name for weather (defaults to boss's city in COMPANION_MEMORY.md, e.g. 深圳)" },
                "note": { "type": "string", "description": "Short dated note to append into COMPANION_MEMORY.md" },
                "content": { "type": "string", "description": "Full updated markdown content for COMPANION_MEMORY.md" },
                "job_id": { "type": "string", "description": "Proposal job_id to authorize for immediate execution" },
                "agent_id": { "type": "string", "description": "Target specialist agent_id for `propose`" },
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
        description: "Manage the unified 3-lane agent job queues (immediate | scheduled | long_term): enqueue (auto-fills work_dir from target agent workspace/owned_projects and boosts main-originated tasks to priority >= 75; verify_spec when non-empty must set valid `type`: shell_cmd|http_check|file_exists|peer_verify|all|none), list, get, stats, promote (long_term -> immediate/scheduled), requeue_with_hint (L2 self-heal suspended jobs), reprioritize, or cancel.".into(),
        parameters: json!({
            "type": "object",
            "properties": {
                "action": {
                    "type": "string",
                    "enum": ["stats", "list", "get", "enqueue", "promote", "requeue_with_hint", "reprioritize", "cancel"]
                },
                "job_id": { "type": "string" },
                "agent_id": { "type": "string" },
                "lane": { "type": "string", "enum": ["immediate", "scheduled", "long_term"] },
                "target_lane": { "type": "string", "enum": ["immediate", "scheduled", "long_term"] },
                "spawn_child": { "type": "boolean" },
                "status": { "type": "string" },
                "title": { "type": "string" },
                "prompt": { "type": "string" },
                "priority": { "type": "integer" },
                "work_dir": { "type": "string", "description": "Working directory for execution & verification; auto-resolved from target agent workspace/owned_projects when omitted." },
                "concurrency_key": { "type": "string" },
                "dedup_key": { "type": "string" },
                "run_at": { "type": "string" },
                "delay_secs": { "type": "integer" },
                "cron_expr": { "type": "string" },
                "verify_spec": { "type": "object", "description": "Optional verifier JSON object (`{\"type\":\"shell_cmd\",\"cmd\":\"...\"}` | `http_check` | `file_exists` | `peer_verify` | `all` | `none`); validated on enqueue/promote." },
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
        description: "Operate the Hub-Centric Darwinian Evolution Engine: harvest_digest (0-Token), run_cycle (brain-ops 2-step gene commit), list_genes, list_runs, rollback_gene.".into(),
        parameters: json!({
            "type": "object",
            "properties": {
                "action": {
                    "type": "string",
                    "enum": ["harvest_digest", "run_cycle", "list_genes", "list_runs", "rollback_gene"]
                },
                "reason": { "type": "string" },
                "status": { "type": "string" },
                "gene_id": { "type": "string" },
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
