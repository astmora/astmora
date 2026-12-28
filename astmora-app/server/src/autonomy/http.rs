//! HTTP API routes for Astmora Autonomy v3:
//! - `/api/autonomy/*` (overview, fitness, genes, evolution)
//! - `/api/queues/*` (unified 3-lane job queue CRUD, promote, requeue, cancel, stats)
//! - `/api/plugins/external/{plugin_id}/events` (bidirectional external plugin event ingestion)

use axum::{
    body::Bytes,
    extract::{Extension, Path, Query},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::plugins::PluginRegistry;

use super::{
    companion::{self, CompanionMoment},
    evolution::{self, DirectGeneCommitInput},
    jobs::{EnqueueJobInput, JobFilter, JobLane, JobStatus},
    proposals::SubmitProposalInput,
    pump::AutonomyKernel,
    schema::verify_hmac_sha256_hex,
};

fn err_resp(status: StatusCode, msg: impl Into<String>) -> Response {
    (status, Json(json!({ "error": msg.into() }))).into_response()
}

#[derive(Deserialize, Default)]
pub struct CompanionReachOutBody {
    #[serde(default)]
    pub moment: Option<String>,
    #[serde(default)]
    pub note: Option<String>,
}

pub async fn trigger_companion_reach_out(
    Extension(kernel): Extension<AutonomyKernel>,
    body: Option<Json<CompanionReachOutBody>>,
) -> Response {
    let b = body.map(|Json(v)| v).unwrap_or_default();
    let moment = b
        .moment
        .as_deref()
        .map(CompanionMoment::from_str_opt)
        .unwrap_or(CompanionMoment::ManualGreeting);
    match kernel
        .trigger_companion_outreach(moment, b.note.as_deref())
        .await
    {
        Ok(res) => Json(json!(res)).into_response(),
        Err(e) => {
            let status = if e.contains("already running") {
                StatusCode::CONFLICT
            } else {
                StatusCode::INTERNAL_SERVER_ERROR
            };
            err_resp(status, e)
        }
    }
}

#[derive(Deserialize, Default)]
pub struct CompanionWeatherQuery {
    #[serde(default)]
    pub city: Option<String>,
}

pub async fn get_companion_weather(
    Extension(kernel): Extension<AutonomyKernel>,
    Query(q): Query<CompanionWeatherQuery>,
) -> Response {
    match companion::fetch_live_weather(
        kernel.http_client(),
        q.city.as_deref(),
        kernel.workspace_root(),
    )
    .await
    {
        Ok(report) => Json(json!(report)).into_response(),
        Err(e) => err_resp(StatusCode::BAD_GATEWAY, e),
    }
}

pub async fn get_autonomy_overview(Extension(kernel): Extension<AutonomyKernel>) -> Response {
    let mode = kernel.evolution_mode();
    let sensor = kernel.sensor_snapshot();
    let fitness = kernel.daily_fitness().ok();
    let recent_runs = evolution::list_evolution_runs(kernel.db(), 10).unwrap_or_default();
    let active_genes = kernel.fitness().list_genes(Some("active"), 20).unwrap_or_default();
    let pending_proposals = if mode.is_maintainer() {
        kernel
            .proposals()
            .list(Some("pending"), 20)
            .unwrap_or_default()
    } else {
        Vec::new()
    };
    let recently_executed_proposals = if mode.is_maintainer() {
        kernel
            .proposals()
            .list_unverified_executed(10)
            .unwrap_or_default()
    } else {
        Vec::new()
    };
    let patrol = kernel.patrol_stats();
    Json(json!({
        "evolution_mode": mode.as_str(),
        "sensor": sensor,
        "today_fitness": fitness,
        "recent_evolution_runs": recent_runs,
        "active_genes": active_genes,
        "pending_proposals": pending_proposals,
        "recently_executed_proposals": recently_executed_proposals,
        "patrol": patrol,
    }))
    .into_response()
}

#[derive(Deserialize)]
pub struct FitnessQuery {
    #[serde(default)]
    pub days: Option<usize>,
}

pub async fn get_autonomy_fitness(
    Extension(kernel): Extension<AutonomyKernel>,
    Query(q): Query<FitnessQuery>,
) -> Response {
    let today = match kernel.daily_fitness() {
        Ok(s) => s,
        Err(e) => return err_resp(StatusCode::INTERNAL_SERVER_ERROR, e),
    };
    let history = kernel
        .fitness()
        .list_fitness_history(q.days.unwrap_or(14))
        .unwrap_or_default();
    Json(json!({
        "today": today,
        "history": history,
    }))
    .into_response()
}

#[derive(Deserialize)]
pub struct GenesQuery {
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default)]
    pub limit: Option<usize>,
}

pub async fn list_autonomy_genes(
    Extension(kernel): Extension<AutonomyKernel>,
    Query(q): Query<GenesQuery>,
) -> Response {
    match kernel
        .fitness()
        .list_genes(q.status.as_deref(), q.limit.unwrap_or(50))
    {
        Ok(genes) => Json(json!({ "genes": genes })).into_response(),
        Err(e) => err_resp(StatusCode::INTERNAL_SERVER_ERROR, e),
    }
}

pub async fn rollback_autonomy_gene(
    Extension(kernel): Extension<AutonomyKernel>,
    Path(gene_id): Path<String>,
) -> Response {
    match kernel
        .fitness()
        .rollback_gene(&gene_id, kernel.runtime(), kernel.experiences())
    {
        Ok(gene) => Json(json!({ "gene": gene })).into_response(),
        Err(e) => err_resp(StatusCode::BAD_REQUEST, e),
    }
}

#[derive(Deserialize)]
pub struct EvolutionListQuery {
    #[serde(default)]
    pub limit: Option<usize>,
}

pub async fn list_evolution_runs(
    Extension(kernel): Extension<AutonomyKernel>,
    Query(q): Query<EvolutionListQuery>,
) -> Response {
    match evolution::list_evolution_runs(kernel.db(), q.limit.unwrap_or(20)) {
        Ok(runs) => Json(json!({ "runs": runs })).into_response(),
        Err(e) => err_resp(StatusCode::INTERNAL_SERVER_ERROR, e),
    }
}

#[derive(Deserialize, Default)]
pub struct TriggerEvolutionBody {
    #[serde(default)]
    pub reason: Option<String>,
}

pub async fn trigger_evolution_run(
    Extension(kernel): Extension<AutonomyKernel>,
    body: Option<Json<TriggerEvolutionBody>>,
) -> Response {
    let reason = body
        .and_then(|b| b.0.reason)
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "manual_api_trigger".to_owned());
    match kernel.run_evolution_cycle(&reason).await {
        Ok(run) => Json(json!({ "run": run })).into_response(),
        Err(e) => err_resp(StatusCode::CONFLICT, e),
    }
}

pub async fn get_evolution_opportunities(Extension(kernel): Extension<AutonomyKernel>) -> Response {
    match evolution::scan_proactive_opportunities(
        kernel.db(),
        kernel.jobs(),
        kernel.fitness(),
        kernel.proposals(),
    ) {
        Ok(digest) => Json(json!(digest)).into_response(),
        Err(e) => err_resp(StatusCode::INTERNAL_SERVER_ERROR, e),
    }
}

#[derive(Deserialize, Default)]
pub struct InspectTraceQuery {
    #[serde(default, alias = "target_agent_id")]
    pub agent_id: String,
    #[serde(default, alias = "window_id")]
    pub session_id: Option<String>,
    #[serde(default)]
    pub limit: Option<usize>,
}

pub async fn get_evolution_trace(
    Extension(kernel): Extension<AutonomyKernel>,
    Query(q): Query<InspectTraceQuery>,
) -> Response {
    match evolution::inspect_session_trace(
        kernel.db(),
        &q.agent_id,
        q.session_id.as_deref(),
        q.limit.unwrap_or(24),
    ) {
        Ok(v) => Json(v).into_response(),
        Err(e) => err_resp(StatusCode::BAD_REQUEST, e),
    }
}

pub async fn apply_evolution_gene(
    Extension(kernel): Extension<AutonomyKernel>,
    Json(input): Json<DirectGeneCommitInput>,
) -> Response {
    match evolution::commit_direct_gene_from_backbrain(
        kernel.db(),
        kernel.jobs(),
        kernel.fitness(),
        kernel.runtime(),
        kernel.experiences(),
        input,
        kernel.evolution_mode(),
    )
    .await
    {
        Ok(run) => Json(json!({ "ok": true, "run": run })).into_response(),
        Err(e) => err_resp(StatusCode::BAD_REQUEST, e),
    }
}

#[derive(Deserialize, Default)]
pub struct TriggerPatrolBody {
    #[serde(default)]
    pub reason: Option<String>,
    #[serde(default)]
    pub force: Option<bool>,
}

pub async fn trigger_backbrain_patrol(
    Extension(kernel): Extension<AutonomyKernel>,
    body: Option<Json<TriggerPatrolBody>>,
) -> Response {
    let b = body.map(|Json(v)| v).unwrap_or_default();
    let reason = b
        .reason
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "manual_backbrain_patrol".to_owned());
    let force = b.force.unwrap_or(true);
    match kernel.trigger_backbrain_patrol(&reason, force).await {
        Ok(res) => Json(res).into_response(),
        Err(e) => err_resp(StatusCode::INTERNAL_SERVER_ERROR, e),
    }
}

#[derive(Deserialize, Default)]
pub struct ProposalsQuery {
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default)]
    pub limit: Option<usize>,
}

pub async fn list_evolution_proposals(
    Extension(kernel): Extension<AutonomyKernel>,
    Query(q): Query<ProposalsQuery>,
) -> Response {
    match kernel
        .proposals()
        .list(q.status.as_deref(), q.limit.unwrap_or(30))
    {
        Ok(proposals) => Json(json!({ "proposals": proposals })).into_response(),
        Err(e) => err_resp(StatusCode::INTERNAL_SERVER_ERROR, e),
    }
}

pub async fn submit_evolution_proposal(
    Extension(kernel): Extension<AutonomyKernel>,
    Json(input): Json<SubmitProposalInput>,
) -> Response {
    match kernel.submit_proposal(input) {
        Ok((proposal, deduped)) => (
            if deduped {
                StatusCode::OK
            } else {
                StatusCode::CREATED
            },
            Json(json!({ "ok": true, "deduped": deduped, "proposal": proposal })),
        )
            .into_response(),
        Err(e) => err_resp(StatusCode::BAD_REQUEST, e),
    }
}

#[derive(Deserialize, Default)]
pub struct ProposalDecisionBody {
    #[serde(default)]
    pub note: Option<String>,
    #[serde(default)]
    pub defer: bool,
}

pub async fn approve_evolution_proposal(
    Extension(kernel): Extension<AutonomyKernel>,
    Path(id): Path<String>,
    body: Option<Json<ProposalDecisionBody>>,
) -> Response {
    let note = body.and_then(|Json(b)| b.note);
    match kernel.approve_proposal(&id, note.as_deref()) {
        Ok((proposal, job)) => Json(json!({
            "ok": true,
            "proposal": proposal,
            "job": job,
        }))
        .into_response(),
        Err(e) => err_resp(StatusCode::BAD_REQUEST, e),
    }
}

#[derive(Deserialize, Default)]
pub struct ProposalVerifyBody {
    #[serde(default = "default_true")]
    pub verified: bool,
    #[serde(default)]
    pub note: Option<String>,
}

pub async fn verify_evolution_proposal(
    Extension(kernel): Extension<AutonomyKernel>,
    Path(id): Path<String>,
    body: Option<Json<ProposalVerifyBody>>,
) -> Response {
    let b = body.map(|Json(v)| v).unwrap_or(ProposalVerifyBody {
        verified: true,
        note: None,
    });
    match kernel.proposals().verify(&id, b.verified, b.note.as_deref()) {
        Ok(proposal) => Json(json!({ "ok": true, "proposal": proposal })).into_response(),
        Err(e) => err_resp(StatusCode::BAD_REQUEST, e),
    }
}

pub async fn dismiss_evolution_proposal(
    Extension(kernel): Extension<AutonomyKernel>,
    Path(id): Path<String>,
    body: Option<Json<ProposalDecisionBody>>,
) -> Response {
    let b = body.map(|Json(v)| v).unwrap_or_default();
    match kernel
        .proposals()
        .dismiss(&id, b.defer, b.note.as_deref())
    {
        Ok(proposal) => Json(json!({ "ok": true, "proposal": proposal })).into_response(),
        Err(e) => err_resp(StatusCode::BAD_REQUEST, e),
    }
}

#[derive(Deserialize)]
pub struct ListQueuesQuery {
    #[serde(default)]
    pub agent_id: Option<String>,
    #[serde(default)]
    pub lane: Option<String>,
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default)]
    pub parent_job_id: Option<String>,
    #[serde(default)]
    pub limit: Option<usize>,
}

pub async fn list_queues(
    Extension(kernel): Extension<AutonomyKernel>,
    Query(q): Query<ListQueuesQuery>,
) -> Response {
    let lane = match q.lane.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(raw) => match JobLane::parse(raw) {
            Ok(l) => Some(l),
            Err(e) => return err_resp(StatusCode::BAD_REQUEST, e),
        },
        None => None,
    };
    let status = q
        .status
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(JobStatus::parse);
    match kernel.jobs().list(JobFilter {
        agent_id: q.agent_id,
        lane,
        status,
        parent_job_id: q.parent_job_id,
        limit: q.limit.unwrap_or(50),
    }) {
        Ok(jobs) => Json(json!({ "jobs": jobs })).into_response(),
        Err(e) => err_resp(StatusCode::INTERNAL_SERVER_ERROR, e),
    }
}

pub async fn enqueue_queue_job(
    Extension(kernel): Extension<AutonomyKernel>,
    Json(input): Json<EnqueueJobInput>,
) -> Response {
    match kernel.jobs().enqueue(input) {
        Ok(out) => (StatusCode::CREATED, Json(out)).into_response(),
        Err(e) => err_resp(StatusCode::BAD_REQUEST, e),
    }
}

pub async fn get_queue_stats(Extension(kernel): Extension<AutonomyKernel>) -> Response {
    match kernel.jobs().stats() {
        Ok(stats) => Json(stats).into_response(),
        Err(e) => err_resp(StatusCode::INTERNAL_SERVER_ERROR, e),
    }
}

pub async fn get_queue_job(
    Extension(kernel): Extension<AutonomyKernel>,
    Path(id): Path<String>,
) -> Response {
    match kernel.jobs().get(&id) {
        Ok(Some(job)) => Json(json!({ "job": job })).into_response(),
        Ok(None) => err_resp(StatusCode::NOT_FOUND, format!("job not found: {id}")),
        Err(e) => err_resp(StatusCode::INTERNAL_SERVER_ERROR, e),
    }
}

#[derive(Deserialize)]
pub struct PromoteJobBody {
    #[serde(default)]
    pub target_lane: Option<String>,
    #[serde(default)]
    pub lane: Option<String>,
    #[serde(default)]
    pub spawn_child: bool,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub prompt: Option<String>,
    #[serde(default)]
    pub delay_secs: Option<i64>,
    #[serde(default)]
    pub priority: Option<i64>,
    #[serde(default)]
    pub verify_spec: Option<Value>,
}

pub async fn promote_queue_job(
    Extension(kernel): Extension<AutonomyKernel>,
    Path(id): Path<String>,
    Json(body): Json<PromoteJobBody>,
) -> Response {
    let raw_lane = body
        .target_lane
        .as_deref()
        .or(body.lane.as_deref())
        .unwrap_or("immediate");
    let lane = match JobLane::parse(raw_lane) {
        Ok(l) => l,
        Err(e) => return err_resp(StatusCode::BAD_REQUEST, e),
    };
    match kernel.jobs().promote(
        &id,
        lane,
        body.spawn_child,
        body.title.as_deref(),
        body.prompt.as_deref(),
        body.delay_secs,
        body.priority,
        body.verify_spec,
        "api_promote",
    ) {
        Ok(job) => Json(json!({ "job": job })).into_response(),
        Err(e) => err_resp(StatusCode::BAD_REQUEST, e),
    }
}

#[derive(Deserialize, Default)]
pub struct RequeueJobBody {
    #[serde(default)]
    pub ops_hint: Option<String>,
    #[serde(default)]
    pub model_override: Option<String>,
    #[serde(default)]
    pub lane: Option<String>,
    #[serde(default)]
    pub delay_secs: Option<i64>,
    #[serde(default = "default_true")]
    pub reset_attempts: bool,
}

fn default_true() -> bool {
    true
}

pub async fn requeue_queue_job(
    Extension(kernel): Extension<AutonomyKernel>,
    Path(id): Path<String>,
    Json(body): Json<RequeueJobBody>,
) -> Response {
    let lane = match JobLane::parse(body.lane.as_deref().unwrap_or("immediate")) {
        Ok(l) => l,
        Err(e) => return err_resp(StatusCode::BAD_REQUEST, e),
    };
    match kernel.jobs().requeue_with_hint(
        &id,
        body.ops_hint.as_deref(),
        body.model_override.as_deref(),
        lane,
        body.delay_secs,
        body.reset_attempts,
    ) {
        Ok(job) => Json(json!({ "job": job })).into_response(),
        Err(e) => err_resp(StatusCode::BAD_REQUEST, e),
    }
}

#[derive(Deserialize, Default)]
pub struct CancelJobBody {
    #[serde(default)]
    pub reason: Option<String>,
}

pub async fn cancel_queue_job(
    Extension(kernel): Extension<AutonomyKernel>,
    Path(id): Path<String>,
    body: Option<Json<CancelJobBody>>,
) -> Response {
    let reason = body
        .and_then(|b| b.0.reason)
        .unwrap_or_else(|| "cancelled via API".to_owned());
    match kernel.cancel_job(&id, &reason) {
        Ok(job) => Json(json!({ "job": job })).into_response(),
        Err(e) => err_resp(StatusCode::BAD_REQUEST, e),
    }
}

/// External plugin inbound event protocol (`POST /api/plugins/external/{plugin_id}/events`).
/// Supports HMAC-SHA256 verification via `X-Astmora-Signature-256: sha256=<hex>` when a shared
/// secret is configured, and either enqueues directly into an agent's queue or routes to
/// `brain-ops` for intelligent decomposition.
pub async fn ingest_external_plugin_event(
    Extension(kernel): Extension<AutonomyKernel>,
    Extension(plugins): Extension<PluginRegistry>,
    Path(plugin_id): Path<String>,
    headers: HeaderMap,
    raw_body: Bytes,
) -> Response {
    // Verify plugin exists (registered external plugin)
    if plugins.get_record(&plugin_id, false).await.is_err() {
        return err_resp(
            StatusCode::NOT_FOUND,
            format!("external plugin `{plugin_id}` is not registered"),
        );
    }

    // Optional HMAC-SHA256 verification if secret is configured via env or header is supplied
    let configured_secret = std::env::var(format!(
        "ASTMORA_PLUGIN_SECRET_{}",
        plugin_id.to_uppercase().replace('-', "_")
    ))
    .ok()
    .or_else(|| std::env::var("ASTMORA_EXTERNAL_EVENT_SECRET").ok())
    .filter(|s| !s.trim().is_empty());

    if let Some(secret) = configured_secret.as_deref() {
        let sig_hdr = headers
            .get("x-astmora-signature-256")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("");
        if !verify_hmac_sha256_hex(secret.as_bytes(), &raw_body, sig_hdr) {
            return err_resp(StatusCode::UNAUTHORIZED, "invalid X-Astmora-Signature-256");
        }
    }

    let payload: Value = match serde_json::from_slice(&raw_body) {
        Ok(v) => v,
        Err(e) => return err_resp(StatusCode::BAD_REQUEST, format!("invalid JSON body: {e}")),
    };

    let event_type = payload
        .get("event_type")
        .or_else(|| payload.get("event"))
        .and_then(Value::as_str)
        .unwrap_or("work_item.dispatched")
        .to_owned();
    plugins.event_bus().publish(
        "plugin.event",
        &plugin_id,
        json!({
            "event_type": event_type,
            "payload": payload,
        }),
    );
    let dispatch_mode = payload
        .get("dispatch_mode")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");

    let agent_id = payload
        .get("agent_id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let prompt = payload
        .get("prompt")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());

    // Pure UI/state change notifications (e.g. `plugin.data_changed`, `plugin.status_changed`,
    // `ui.*`, or explicit `dispatch_mode: broadcast|notify|none`) are broadcast over the plugin
    // WebSocket event bus ONLY — never wake `brain-ops` LLM or enqueue background jobs unless
    // the caller explicitly requested `dispatch_mode: "tactical"` or provided `(agent_id, prompt)`.
    let is_broadcast_only = matches!(dispatch_mode, "broadcast" | "notify" | "none")
        || (dispatch_mode != "tactical"
            && (agent_id.is_none() || prompt.is_none())
            && (event_type.starts_with("plugin.") || event_type.starts_with("ui.")));
    if is_broadcast_only {
        return (
            StatusCode::OK,
            Json(json!({
                "accepted": true,
                "mode": "broadcast",
                "plugin_id": plugin_id,
                "event_type": event_type,
            })),
        )
            .into_response();
    }

    if dispatch_mode == "tactical" || agent_id.is_none() || prompt.is_none() {
        let k = kernel.clone();
        let pid = plugin_id.clone();
        let ev = event_type.clone();
        let pl = payload.clone();
        tokio::spawn(async move {
            if let Err(err) = k.dispatch_tactical_event(&pid, &ev, &pl).await {
                tracing::warn!(plugin_id = %pid, event = %ev, error = %err, "tactical plugin event dispatch failed");
            }
        });
        return (
            StatusCode::ACCEPTED,
            Json(json!({
                "accepted": true,
                "mode": "tactical",
                "plugin_id": plugin_id,
                "event_type": event_type,
            })),
        )
            .into_response();
    }

    let input = EnqueueJobInput {
        agent_id: agent_id.unwrap().to_owned(),
        lane: payload
            .get("lane")
            .and_then(Value::as_str)
            .map(str::to_owned),
        kind: payload
            .get("kind")
            .and_then(Value::as_str)
            .map(str::to_owned),
        parent_job_id: payload
            .get("parent_job_id")
            .and_then(Value::as_str)
            .map(str::to_owned),
        title: payload
            .get("title")
            .and_then(Value::as_str)
            .unwrap_or(&event_type)
            .to_owned(),
        prompt: prompt.unwrap().to_owned(),
        priority: payload.get("priority").and_then(Value::as_i64),
        concurrency_key: payload
            .get("concurrency_key")
            .and_then(Value::as_str)
            .map(str::to_owned),
        dedup_key: payload
            .get("dedup_key")
            .and_then(Value::as_str)
            .map(str::to_owned),
        work_dir: payload
            .get("work_dir")
            .and_then(Value::as_str)
            .map(str::to_owned),
        run_at: payload
            .get("run_at")
            .and_then(Value::as_str)
            .map(str::to_owned),
        delay_secs: payload.get("delay_secs").and_then(Value::as_i64),
        cron_expr: payload
            .get("cron_expr")
            .and_then(Value::as_str)
            .map(str::to_owned),
        verify_spec: payload.get("verify_spec").cloned(),
        source: Some(format!("plugin:{plugin_id}:{event_type}")),
        external_ref: payload
            .get("external_ref")
            .and_then(Value::as_str)
            .map(str::to_owned),
        callback_url: payload
            .get("callback_url")
            .and_then(Value::as_str)
            .map(str::to_owned),
        callback_secret: payload
            .get("callback_secret")
            .and_then(Value::as_str)
            .map(str::to_owned),
        model_override: payload
            .get("model_override")
            .and_then(Value::as_str)
            .map(str::to_owned),
        max_retries: payload
            .get("max_retries")
            .and_then(Value::as_u64)
            .map(|v| v as u32),
    };

    match kernel.jobs().enqueue(input) {
        Ok(out) => (
            StatusCode::CREATED,
            Json(json!({
                "accepted": true,
                "mode": "direct",
                "plugin_id": plugin_id,
                "event_type": event_type,
                "job": out.job,
                "deduplicated": out.deduplicated,
            })),
        )
            .into_response(),
        Err(e) => err_resp(StatusCode::BAD_REQUEST, e),
    }
}
