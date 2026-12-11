//! Layer 0 + Layer 1 + Layer 2 Runtime Kernel:
//! 0-Token Job Pump, Gene Injection, Objective Verification, Backoff/Suspension,
//! Signed Callback Webhooks, and Event-Driven Hub Brain Wakeups (`brain-ops`).

use std::{
    collections::HashSet,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, AtomicU32, Ordering},
        Arc, Mutex,
    },
    time::{Duration, Instant},
};

use chrono::Utc;
use serde_json::{json, Value};

use astmora_core::{
    domain::{
        hub_mind_role_goal, HotSession, SessionEngine, SessionKind, SessionStatus, SharedSqlite,
        BRAIN_OPS_SESSION_ID, HUB_AGENT_ID, MAIN_SESSION_ID,
    },
    runtime::{Runtime, TurnRequest},
};

use crate::{
    bus::{AttentionBus, AttentionLevel, NewNotice, ServiceNoticeLevel},
    library::experiences::ExperienceService,
};

use super::{
    companion::{self, CompanionMoment, CompanionOutreachResult},
    evolution::{self, EvolutionRunRecord},
    fitness::{FitnessDailySnapshot, GeneStore},
    jobs::{JobFilter, JobLane, JobRecord, JobStatus, JobStore},
    schema::hmac_sha256_hex,
    sensor::{
        collect_sensor_snapshot, count_git_dirty_files, AutonomySensorSnapshot, EnergyState,
    },
    verifier::{classify_failure, compute_backoff_secs, run_verifier, FailureClass, VerifySpec},
};

const MAX_CONCURRENT_JOBS: usize = 4;
const DEFAULT_JOB_TIMEOUT_SECS: u64 = 420;

pub type DirectiveDispatcher = Arc<
    dyn Fn(
            crate::hub_control::CreateDirectiveInput,
        ) -> Result<Option<crate::hub_control::HubDirectiveRecord>, String>
        + Send
        + Sync,
>;

#[derive(Clone)]
pub struct AutonomyKernel {
    inner: Arc<AutonomyInner>,
}

struct AutonomyInner {
    db: SharedSqlite,
    jobs: JobStore,
    fitness: GeneStore,
    runtime: Runtime,
    experiences: ExperienceService,
    bus: AttentionBus,
    workspace_root: PathBuf,
    http_client: reqwest::Client,
    draining: AtomicBool,
    pump_started: AtomicBool,
    evolution_in_flight: AtomicBool,
    companion_in_flight: AtomicBool,
    ops_wake_in_flight: AtomicBool,
    strategy_wake_in_flight: AtomicBool,
    /// Default-off mirror of `HubAutonomyPolicy::auto_promote_long_term`. Pump 4c only
    /// wakes `brain-ops` to promote `long_term` jobs when this is explicitly `true`.
    auto_promote_long_term: AtomicBool,
    busy_agents: Mutex<HashSet<String>>,
    busy_keys: Mutex<HashSet<String>>,
    last_ops_wake: Mutex<Option<Instant>>,
    last_strategy_wake: Mutex<Option<Instant>>,
    last_evolve_wake: Mutex<Option<Instant>>,
    evolve_consecutive_failures: AtomicU32,
    directive_dispatcher: std::sync::RwLock<Option<DirectiveDispatcher>>,
}

struct JobLeaseGuard {
    inner: Arc<AutonomyInner>,
    agent_id: String,
    concurrency_key: String,
}

impl Drop for JobLeaseGuard {
    fn drop(&mut self) {
        if let Ok(mut agents) = self.inner.busy_agents.lock() {
            agents.remove(&self.agent_id);
        }
        if !self.concurrency_key.is_empty() {
            if let Ok(mut keys) = self.inner.busy_keys.lock() {
                keys.remove(&self.concurrency_key);
            }
        }
    }
}

struct FlagGuard<'a>(&'a AtomicBool);
impl Drop for FlagGuard<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

impl AutonomyKernel {
    pub fn open(
        db: SharedSqlite,
        runtime: Runtime,
        experiences: ExperienceService,
        bus: AttentionBus,
        workspace_root: PathBuf,
    ) -> Result<Self, String> {
        let jobs = JobStore::from_shared(db.clone())?;
        let fitness = GeneStore::open(db.clone())?;
        let http_client = reqwest::Client::builder()
            .timeout(Duration::from_secs(15))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());

        Ok(Self {
            inner: Arc::new(AutonomyInner {
                db,
                jobs,
                fitness,
                runtime,
                experiences,
                bus,
                workspace_root,
                http_client,
                draining: AtomicBool::new(false),
                pump_started: AtomicBool::new(false),
                evolution_in_flight: AtomicBool::new(false),
                companion_in_flight: AtomicBool::new(false),
                ops_wake_in_flight: AtomicBool::new(false),
                strategy_wake_in_flight: AtomicBool::new(false),
                busy_agents: Mutex::new(HashSet::new()),
                busy_keys: Mutex::new(HashSet::new()),
                last_ops_wake: Mutex::new(None),
                last_strategy_wake: Mutex::new(None),
                last_evolve_wake: Mutex::new(None),
                evolve_consecutive_failures: AtomicU32::new(0),
                auto_promote_long_term: AtomicBool::new(false),
                directive_dispatcher: std::sync::RwLock::new(None),
            }),
        })
    }

    pub fn attach_directive_dispatcher(&self, dispatcher: DirectiveDispatcher) {
        if let Ok(mut guard) = self.inner.directive_dispatcher.write() {
            *guard = Some(dispatcher);
        }
    }

    /// Keep the 4c long_term promotion switch in sync with the persisted
    /// `HubAutonomyPolicy::auto_promote_long_term` (default `false` = owner-gated).
    pub fn set_auto_promote_long_term(&self, enabled: bool) {
        self.inner
            .auto_promote_long_term
            .store(enabled, Ordering::SeqCst);
    }

    pub fn auto_promote_long_term(&self) -> bool {
        self.inner.auto_promote_long_term.load(Ordering::SeqCst)
    }

    /// Cancel a queued/running job and stop its in-flight agent session (if any).
    /// Mirrors `JobStore::cancel`, then issues `runtime.stop(agent_id, session_id)` so a
    /// cancelled running job does not keep burning an LLM turn after cancellation.
    pub fn cancel_job(&self, job_id: &str, reason: &str) -> Result<JobRecord, String> {
        let job = self.inner.jobs.cancel(job_id, reason)?;
        if let Some(sid) = job.session_id.as_deref() {
            if !sid.is_empty() && self.inner.runtime.is_session_active(&job.agent_id, sid) {
                let stopped = self.inner.runtime.stop(&job.agent_id, sid);
                tracing::info!(
                    job_id = %job.id,
                    agent_id = %job.agent_id,
                    session_id = %sid,
                    stopped,
                    "cancelled job's in-flight session stop signal issued"
                );
            }
        }
        Ok(job)
    }

    fn dispatch_via_bus(
        &self,
        input: crate::hub_control::CreateDirectiveInput,
    ) -> Option<Result<Option<crate::hub_control::HubDirectiveRecord>, String>> {
        let cb = self
            .inner
            .directive_dispatcher
            .read()
            .ok()
            .and_then(|g| g.clone())?;
        Some(cb(input))
    }

    pub fn db(&self) -> &SharedSqlite {
        &self.inner.db
    }

    pub fn jobs(&self) -> &JobStore {
        &self.inner.jobs
    }

    pub fn fitness(&self) -> &GeneStore {
        &self.inner.fitness
    }

    pub fn runtime(&self) -> &Runtime {
        &self.inner.runtime
    }

    pub fn experiences(&self) -> &ExperienceService {
        &self.inner.experiences
    }

    pub fn workspace_root(&self) -> &Path {
        &self.inner.workspace_root
    }

    pub fn http_client(&self) -> &reqwest::Client {
        &self.inner.http_client
    }

    pub async fn trigger_companion_outreach(
        &self,
        moment: CompanionMoment,
        extra_note: Option<&str>,
    ) -> Result<CompanionOutreachResult, String> {
        if self
            .inner
            .companion_in_flight
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
        {
            return Err("a companion outreach turn is already running".to_owned());
        }
        let _guard = FlagGuard(&self.inner.companion_in_flight);
        companion::run_companion_outreach(
            &self.inner.db,
            &self.inner.jobs,
            &self.inner.runtime,
            &self.inner.bus,
            &self.inner.http_client,
            &self.inner.workspace_root,
            moment,
            extra_note,
        )
        .await
    }

    pub fn set_draining(&self, draining: bool) {
        self.inner.draining.store(draining, Ordering::SeqCst);
    }

    pub fn is_draining(&self) -> bool {
        self.inner.draining.load(Ordering::SeqCst)
    }

    pub fn sensor_snapshot(&self) -> AutonomySensorSnapshot {
        // `quota_restricted` flag is currently always false at this call site; the real
        // quota signal (llm health `quota_exhausted_1h` per-model) is OR-ed in inside
        // `collect_sensor_snapshot` so `EnergyState::Yellow` engages on quota pressure.
        collect_sensor_snapshot(
            &self.inner.db,
            &self.inner.jobs,
            self.is_draining(),
            false,
        )
    }

    pub fn daily_fitness(&self) -> Result<FitnessDailySnapshot, String> {
        self.inner.fitness.compute_and_store_daily_fitness()
    }

    /// Manually or automatically run one Hub-Centric 2-Step Evolution cycle.
    pub async fn run_evolution_cycle(
        &self,
        trigger_reason: &str,
    ) -> Result<EvolutionRunRecord, String> {
        if self
            .inner
            .evolution_in_flight
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
        {
            return Err("an evolution cycle is already running".to_owned());
        }
        let _guard = FlagGuard(&self.inner.evolution_in_flight);
        evolution::run_hub_evolution_cycle(
            &self.inner.db,
            &self.inner.jobs,
            &self.inner.fitness,
            &self.inner.runtime,
            &self.inner.experiences,
            trigger_reason,
        )
        .await
    }

    /// Spawns the 0-Token background job pump & brain-wakeup scheduler. Safe to call once.
    pub fn spawn_pump(&self) {
        if self
            .inner
            .pump_started
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
        {
            return;
        }

        // Recover any jobs left in `running`/`verifying` across a server restart
        match self.inner.jobs.recover_interrupted_on_startup() {
            Ok(n) if n > 0 => {
                tracing::warn!(
                    recovered = n,
                    "autonomy v3 startup recovery requeued interrupted jobs"
                );
            }
            Err(err) => {
                tracing::error!(error = %err, "autonomy v3 startup recovery failed");
            }
            _ => {}
        }

        let kernel = self.clone();
        tokio::spawn(async move {
            let mut ticker = tokio::time::interval(Duration::from_secs(2));
            ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                ticker.tick().await;
                kernel.pump_tick().await;
            }
        });
    }

    async fn pump_tick(&self) {
        // 1. Promote due scheduled jobs (0-Token)
        if let Ok(promoted) = self.inner.jobs.promote_due_scheduled(Utc::now()) {
            if !promoted.is_empty() {
                tracing::info!(
                    count = promoted.len(),
                    "autonomy pump promoted due scheduled jobs to immediate"
                );
            }
        }

        // 2. Collect 0-Token homeostasis sensor snapshot
        let sensor = self.sensor_snapshot();

        // 3. Claim and dispatch runnable immediate jobs (respecting energy + concurrency locks)
        if sensor.energy.allows_normal_jobs() && !self.is_draining() {
            loop {
                let active_count = self
                    .inner
                    .busy_agents
                    .lock()
                    .map(|g| g.len())
                    .unwrap_or(0);
                if active_count >= MAX_CONCURRENT_JOBS {
                    break;
                }
                let (busy_agents_snap, busy_keys_snap) = {
                    let a = self
                        .inner
                        .busy_agents
                        .lock()
                        .map(|g| g.clone())
                        .unwrap_or_default();
                    let k = self
                        .inner
                        .busy_keys
                        .lock()
                        .map(|g| g.clone())
                        .unwrap_or_default();
                    (a, k)
                };
                match self
                    .inner
                    .jobs
                    .claim_next_runnable(&busy_agents_snap, &busy_keys_snap)
                {
                    Ok(Some(job)) => {
                        if let Ok(mut a) = self.inner.busy_agents.lock() {
                            a.insert(job.agent_id.clone());
                        }
                        if !job.concurrency_key.is_empty() {
                            if let Ok(mut k) = self.inner.busy_keys.lock() {
                                k.insert(job.concurrency_key.clone());
                            }
                        }
                        let lease = JobLeaseGuard {
                            inner: self.inner.clone(),
                            agent_id: job.agent_id.clone(),
                            concurrency_key: job.concurrency_key.clone(),
                        };
                        let k = self.clone();
                        tokio::spawn(async move {
                            let _lease = lease;
                            k.execute_claimed_job(job).await;
                        });
                    }
                    Ok(None) => break,
                    Err(err) => {
                        tracing::error!(error = %err, "autonomy pump claim_next_runnable failed");
                        break;
                    }
                }
            }
        }

        // 4. Event-driven Brain Wakeups (cooldown-gated, 0-Token triggered)
        let cooldown = Duration::from_secs(wake_cooldown_secs());

        // 4a. L2 Self-Healing: wake `brain-ops` if suspended jobs exist
        if sensor.queues.suspended > 0 && !self.is_draining() {
            let can_wake = self
                .inner
                .last_ops_wake
                .lock()
                .ok()
                .map(|g| g.map(|t| t.elapsed() >= cooldown).unwrap_or(true))
                .unwrap_or(false);
            if can_wake
                && !self.inner.ops_wake_in_flight.load(Ordering::SeqCst)
                && !self
                    .inner
                    .runtime
                    .is_session_active(HUB_AGENT_ID, BRAIN_OPS_SESSION_ID)
            {
                if let Ok(mut g) = self.inner.last_ops_wake.lock() {
                    *g = Some(Instant::now());
                }
                let k = self.clone();
                tokio::spawn(async move {
                    k.wake_mind_ops_for_suspended().await;
                });
            }
        }

        // 4a-bis. 0-Token Chat Fitness Settlement for active `guide_clause` genes (auto-rollback on regression)
        if let Ok(rolled_back) = self
            .inner
            .fitness
            .settle_guide_gene_fitness(&self.inner.runtime, &self.inner.experiences)
        {
            if !rolled_back.is_empty() {
                tracing::warn!(
                    rolled_back = ?rolled_back,
                    "autonomy v3 auto-rolled back regressed GUIDE.md gene(s)"
                );
            }
        }

        // 4b. Self-Evolution: when GREEN and unharvested golden_samples OR chat frictions/corrections
        // exist, run Hub 2-Step Evolution (Proposer -> Guardian -> 0-Token Commit)
        let has_job_golden = sensor.queues.golden_unharvested > 0;
        let has_chat_signals = !has_job_golden && evolution::has_pending_chat_signals(&self.inner.db);
        if sensor.energy == EnergyState::Green
            && (has_job_golden || has_chat_signals)
            && !self.is_draining()
        {
            let fail_streak = self.inner.evolve_consecutive_failures.load(Ordering::Relaxed);
            let effective_cooldown = Duration::from_secs(
                (cooldown.as_secs().saturating_mul(1u64 << fail_streak.min(4))).min(1800),
            );
            let can_evolve = self
                .inner
                .last_evolve_wake
                .lock()
                .ok()
                .map(|g| g.map(|t| t.elapsed() >= effective_cooldown).unwrap_or(true))
                .unwrap_or(false);
            if can_evolve && !self.inner.evolution_in_flight.load(Ordering::SeqCst) {
                if let Ok(mut g) = self.inner.last_evolve_wake.lock() {
                    *g = Some(Instant::now());
                }
                let trigger = if has_job_golden {
                    "golden_sample_harvest"
                } else {
                    "chat_friction_harvest"
                };
                let k = self.clone();
                tokio::spawn(async move {
                    let res = k.run_evolution_cycle(trigger).await;
                    if let Ok(mut g) = k.inner.last_evolve_wake.lock() {
                        *g = Some(Instant::now());
                    }
                    match res {
                        Ok(run) => {
                            k.inner.evolve_consecutive_failures.store(0, Ordering::Relaxed);
                            tracing::info!(
                                run_id = %run.id,
                                trigger,
                                status = %run.status,
                                gene_id = ?run.gene_id,
                                "autonomy v3 hub evolution cycle completed"
                            );
                        }
                        Err(err) => {
                            let streak = k
                                .inner
                                .evolve_consecutive_failures
                                .fetch_add(1, Ordering::Relaxed)
                                + 1;
                            tracing::warn!(
                                error = %err,
                                trigger,
                                consecutive_failures = streak,
                                "autonomy v3 hub evolution cycle failed (backing off)"
                            );
                        }
                    }
                });
            }
        }

        // 4c. Self-Development (owner-gated via `HubAutonomyPolicy::auto_promote_long_term`,
        // default OFF): when GREEN, idle immediate queue, and non-empty long_term queue,
        // wake `brain-ops` to pick & promote the next valuable long_term job.
        // Default-off ensures no unattended auto-promotion of coding work without a human decision.
        if self.auto_promote_long_term()
            && sensor.energy == EnergyState::Green
            && sensor.queues.immediate_queued == 0
            && sensor.queues.running == 0
            && sensor.queues.verifying == 0
            && sensor.queues.long_term_queued > 0
            && !self.is_draining()
        {
            let can_strat = self
                .inner
                .last_strategy_wake
                .lock()
                .ok()
                .map(|g| g.map(|t| t.elapsed() >= cooldown).unwrap_or(true))
                .unwrap_or(false);
            if can_strat
                && !self.inner.strategy_wake_in_flight.load(Ordering::SeqCst)
                && !self.inner.evolution_in_flight.load(Ordering::SeqCst)
                && !self
                    .inner
                    .runtime
                    .is_session_active(HUB_AGENT_ID, BRAIN_OPS_SESSION_ID)
            {
                if let Ok(mut g) = self.inner.last_strategy_wake.lock() {
                    *g = Some(Instant::now());
                }
                let k = self.clone();
                tokio::spawn(async move {
                    k.wake_mind_strategy_for_long_term().await;
                });
            }
        }
        // 4d. Shaniu Companion Life-Rhythm Check (0-Token presence/tact evaluator, zero mechanical cron!)
        if sensor.energy == EnergyState::Green
            && !self.is_draining()
            && !self.inner.companion_in_flight.load(Ordering::SeqCst)
            && !self
                .inner
                .runtime
                .is_session_active(HUB_AGENT_ID, MAIN_SESSION_ID)
        {
            let now_utc = Utc::now();
            let activity = companion::collect_owner_activity(&self.inner.db, now_utc);
            if let Some(moment) = companion::evaluate_companion_moment(&activity, now_utc) {
                let k = self.clone();
                tokio::spawn(async move {
                    match k.trigger_companion_outreach(moment, None).await {
                        Ok(res) => {
                            tracing::info!(
                                moment = %res.moment,
                                seq = res.assistant_seq,
                                "shaniu companion proactive outreach delivered to hub main"
                            );
                        }
                        Err(err) => {
                            tracing::warn!(error = %err, "shaniu companion outreach failed");
                        }
                    }
                });
            }
        }
    }

    /// Executes a single claimed job end-to-end:
    /// gene injection -> isolated HotSession -> LLM turn -> 0-Token verifier ->
    /// done / backoff retry / suspended + callback webhook + fitness update.
    async fn execute_claimed_job(&self, job: JobRecord) {
        tracing::info!(
            job_id = %job.id,
            agent_id = %job.agent_id,
            attempt = job.attempt_count,
            title = %job.title,
            "autonomy executing claimed job"
        );

        let resolved_work_dir = resolve_job_work_dir(&self.inner.workspace_root, &job.work_dir);

        // Dirty-repo guard ONLY for low-priority autonomous background tasks from brain-dispatch
        if job.priority < 50
            && job.source.starts_with("hub_strategy")
            && !job.work_dir.trim().is_empty()
        {
            if let Some(dirty) = count_git_dirty_files(&resolved_work_dir) {
                if dirty > 0 {
                    let msg = format!(
                        "dirty_repo_guard: {} uncommitted changes in {}; deferred to protect user WIP",
                        dirty,
                        resolved_work_dir.display()
                    );
                    let _ = self.inner.jobs.mark_blocked(&job.id, &msg);
                    return;
                }
            }
        }

        // Notify callback that job started running
        if !job.callback_url.trim().is_empty() {
            self.deliver_callback_webhook(&job, "job.running").await;
        }

        // Select and inject active verified genes for this agent / domain / prompt
        let active_genes = self
            .inner
            .fitness
            .select_active_genes_for_job(&job.agent_id, &job.work_dir, &job.prompt, 6)
            .unwrap_or_default();
        let injected_gene_ids: Vec<String> =
            active_genes.iter().map(|g| g.gene_id.clone()).collect();
        let _ = self.inner.fitness.record_gene_injection(&injected_gene_ids);

        // Build enriched prompt (with genes, retry stderr feedback, and ops_hint)
        let full_prompt = build_job_execution_prompt(&job, &resolved_work_dir, &active_genes);

        // Create isolated background HotSession for this attempt
        let session_id = format!("job-{}-a{}", job.id, job.attempt_count);
        let now = Utc::now();
        let bg_session = HotSession {
            id: session_id.clone(),
            agent_id: job.agent_id.clone(),
            kind: SessionKind::Background,
            engine: SessionEngine::Api,
            model: job.model_override.clone(),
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
            goal: Some(job.title.clone()),
            cwd: Some(resolved_work_dir.to_string_lossy().to_string()),
            capability: Some("autonomy_job".to_owned()),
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
        if let Err(err) = self.inner.runtime.sessions().create(&bg_session).await {
            let err_msg = format!("create job session failed: {err}");
            self.handle_runtime_failure(
                &job,
                FailureClass::TransientInfra,
                "session_create_err",
                &err_msg,
                &injected_gene_ids,
            )
            .await;
            return;
        }

        let req = TurnRequest {
            agent_id: job.agent_id.clone(),
            session_id: session_id.clone(),
            message: full_prompt,
            images: Vec::new(),
            model_override: job.model_override.clone(),
        };
        let timeout_secs = std::env::var("ASTMORA_JOB_TIMEOUT_SECS")
            .ok()
            .and_then(|s| s.parse::<u64>().ok())
            .filter(|v| *v >= 30 && *v <= 1800)
            .unwrap_or(DEFAULT_JOB_TIMEOUT_SECS);

        let turn_res =
            tokio::time::timeout(Duration::from_secs(timeout_secs), self.inner.runtime.run_turn(req, None))
                .await;

        match turn_res {
            Ok(Ok(outcome)) => {
                let result_summary = truncate_chars(&outcome.content, 2000);
                if let Err(err) = self.inner.jobs.mark_verifying(
                    &job.id,
                    &session_id,
                    &result_summary,
                    &injected_gene_ids,
                ) {
                    tracing::error!(job_id = %job.id, error = %err, "mark_verifying failed");
                }

                let spec = VerifySpec::from_value(&job.verify_spec);
                let verify = run_verifier(
                    &spec,
                    &self.inner.workspace_root,
                    &job.work_dir,
                    &self.inner.runtime,
                    &job.id,
                    &outcome.content,
                )
                .await;

                if verify.passed {
                    match self.inner.jobs.mark_done(&job.id, &verify.output) {
                        Ok(done_job) => {
                            let _ = self
                                .inner
                                .fitness
                                .record_gene_outcome(&injected_gene_ids, true);
                            let _ = self.inner.fitness.compute_and_store_daily_fitness();
                            tracing::info!(
                                job_id = %done_job.id,
                                attempt = done_job.attempt_count,
                                golden_sample = done_job.golden_sample,
                                "autonomy job verified and marked done"
                            );
                            if !done_job.callback_url.trim().is_empty() {
                                self.deliver_callback_webhook(&done_job, "job.done").await;
                            }
                            if matches!(
                                done_job.source.as_str(),
                                "hub_authorized" | "hub_proposal"
                            ) {
                                let _ = companion::report_authorized_job_to_owner(
                                    &self.inner.runtime,
                                    &self.inner.bus,
                                    &done_job,
                                )
                                .await;
                            }
                        }
                        Err(err) => {
                            tracing::error!(job_id = %job.id, error = %err, "mark_done failed");
                        }
                    }
                } else {
                    let fc = classify_failure(
                        true,
                        &verify.output,
                        &verify.error_sig,
                        &job.error_sig,
                    );
                    let _ = self
                        .inner
                        .fitness
                        .record_gene_outcome(&injected_gene_ids, false);

                    let should_suspend =
                        fc == FailureClass::SameErrorLoop || job.attempt_count >= job.max_retries;
                    if should_suspend {
                        if let Ok(susp_job) = self.inner.jobs.mark_suspended(
                            &job.id,
                            fc.as_str(),
                            &verify.error_sig,
                            &verify.output,
                            &verify.output,
                        ) {
                            let _ = self.inner.fitness.compute_and_store_daily_fitness();
                            tracing::warn!(
                                job_id = %susp_job.id,
                                failure_class = %fc.as_str(),
                                attempt = susp_job.attempt_count,
                                "autonomy job suspended for brain-ops L2 self-heal"
                            );
                            if !susp_job.callback_url.trim().is_empty() {
                                self.deliver_callback_webhook(&susp_job, "job.suspended")
                                    .await;
                            }
                            if matches!(
                                susp_job.source.as_str(),
                                "hub_authorized" | "hub_proposal"
                            ) {
                                let _ = companion::report_authorized_job_to_owner(
                                    &self.inner.runtime,
                                    &self.inner.bus,
                                    &susp_job,
                                )
                                .await;
                            }
                        }
                    } else {
                        let backoff = compute_backoff_secs(job.attempt_count, fc);
                        let _ = self.inner.jobs.schedule_retry(
                            &job.id,
                            fc.as_str(),
                            &verify.error_sig,
                            &verify.output,
                            &verify.output,
                            backoff,
                            false,
                        );
                        tracing::info!(
                            job_id = %job.id,
                            failure_class = %fc.as_str(),
                            backoff_secs = backoff,
                            attempt = job.attempt_count,
                            "autonomy job verify failed; scheduled L1 self-correction retry"
                        );
                    }
                }
            }
            Ok(Err(err)) => {
                let err_str = err.to_string();
                let sig = super::verifier::compute_error_signature(&err_str);
                let fc = classify_failure(false, &err_str, &sig, &job.error_sig);
                self.handle_runtime_failure(&job, fc, &sig, &err_str, &injected_gene_ids)
                    .await;
            }
            Err(_) => {
                let _ = self.inner.runtime.stop(&job.agent_id, &session_id);
                let err_str = format!("job turn timed out after {timeout_secs}s");
                let sig = "turn_timeout".to_owned();
                let fc = classify_turn_timeout_failure(&job.error_sig);
                self.handle_runtime_failure(&job, fc, &sig, &err_str, &injected_gene_ids)
                    .await;
            }
        }
    }

    async fn handle_runtime_failure(
        &self,
        job: &JobRecord,
        fc: FailureClass,
        sig: &str,
        err_str: &str,
        injected_gene_ids: &[String],
    ) {
        match decide_runtime_failure(fc, job.attempt_count, job.max_retries) {
            RuntimeFailureDecision::Retry {
                backoff_secs,
                refund_attempt,
            } => {
                if fc != FailureClass::TransientInfra {
                    let _ = self
                        .inner
                        .fitness
                        .record_gene_outcome(injected_gene_ids, false);
                }
                let _ = self.inner.jobs.schedule_retry(
                    &job.id,
                    fc.as_str(),
                    sig,
                    err_str,
                    "",
                    backoff_secs,
                    refund_attempt,
                );
                tracing::info!(
                    job_id = %job.id,
                    failure_class = %fc.as_str(),
                    error_sig = %sig,
                    backoff_secs,
                    attempt = job.attempt_count,
                    "autonomy job runtime failure; scheduled retry"
                );
            }
            RuntimeFailureDecision::Suspend => {
                let _ = self
                    .inner
                    .fitness
                    .record_gene_outcome(injected_gene_ids, false);
                if let Ok(susp_job) = self
                    .inner
                    .jobs
                    .mark_suspended(&job.id, fc.as_str(), sig, err_str, "")
                {
                    let _ = self.inner.fitness.compute_and_store_daily_fitness();
                    tracing::warn!(
                        job_id = %susp_job.id,
                        failure_class = %fc.as_str(),
                        error_sig = %sig,
                        attempt = susp_job.attempt_count,
                        "autonomy job suspended for brain-ops L2 self-heal"
                    );
                    if !susp_job.callback_url.trim().is_empty() {
                        self.deliver_callback_webhook(&susp_job, "job.suspended")
                            .await;
                    }
                    if matches!(
                        susp_job.source.as_str(),
                        "hub_authorized" | "hub_proposal"
                    ) {
                        let _ = companion::report_authorized_job_to_owner(
                            &self.inner.runtime,
                            &self.inner.bus,
                            &susp_job,
                        )
                        .await;
                    }
                }
            }
        }
    }

    /// L2 Self-Healing: wakes `brain-ops` to inspect `suspended` jobs and call
    /// `hub_queue(action="requeue_with_hint", ...)` with concrete root-cause guidance.
    pub async fn wake_mind_ops_for_suspended(&self) {
        if self
            .inner
            .ops_wake_in_flight
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
        {
            return;
        }
        let _guard = FlagGuard(&self.inner.ops_wake_in_flight);

        let suspended = match self.inner.jobs.list(JobFilter {
            status: Some(JobStatus::Suspended),
            limit: 6,
            ..Default::default()
        }) {
            Ok(rows) if !rows.is_empty() => rows,
            _ => return,
        };

        let items: Vec<Value> = suspended
            .iter()
            .map(|j| {
                json!({
                    "job_id": j.id,
                    "agent_id": j.agent_id,
                    "title": j.title,
                    "work_dir": j.work_dir,
                    "attempt_count": j.attempt_count,
                    "max_retries": j.max_retries,
                    "failure_class": j.failure_class,
                    "error_sig": j.error_sig,
                    "last_error": truncate_chars(&j.last_error, 800),
                    "verify_output": truncate_chars(&j.verify_output, 800),
                    "previous_ops_hint": j.ops_hint,
                    "prompt_excerpt": truncate_chars(&j.prompt, 500),
                })
            })
            .collect();

        let suspended_ids: Vec<String> = suspended.iter().map(|j| j.id.clone()).collect();
        let prompt = format!(
            r#"你是 Astmora 智能中枢的后台 (`brain-ops`)。
以下任务在自动重试或发生同错循环 (`same_error_loop`) 后进入 `suspended` 挂起状态，需要你执行 L2 根因诊断与自愈调度：

```json
{}
```

请针对每个挂起任务分析报错根因：
1. 如果你能够通过具体修复指导（如指出具体缺失的字段/文件/命令/测试断言/退出码/路径问题，或切换更强模型）帮助执行 Agent 突破卡点，**必须调用 `hub_queue` 工具**执行：
   `action: "requeue_with_hint"`, `job_id: "<id>"`, `ops_hint: "<清晰、具体、可执行的修复指导>"`, `reset_attempts: true`, `lane: "immediate"`（如是能力瓶颈也可传 `model_override`）。
2. 如果某个任务已经由 `ops_hint` 修复过一次仍然失败、或属于真实环境硬缺失（如缺失外部凭证），则调用 `hub_queue(action="cancel", job_id="...", reason="...")` 并简述需要人类介入的原因；若确需主人拍板或提供凭证，结束后用 `directive_report(status="waiting_decision", urgent=true, summary=...)` 升级汇报，否则用 `directive_report(status="done", summary=...)` 收口。

请直接采取工具行动，不要只给口头建议！"#,
            serde_json::to_string_pretty(&items).unwrap_or_else(|_| "[]".to_owned())
        );

        if let Some(bus_res) = self.dispatch_via_bus(crate::hub_control::CreateDirectiveInput {
            target_brain: BRAIN_OPS_SESSION_ID.to_owned(),
            title: format!("L2 自愈挂起任务（{} 项）", suspended.len()),
            goal: prompt.clone(),
            context: Some(json!({ "suspended_job_ids": suspended_ids })),
            priority: Some(75),
            source: Some("autonomy_ops_heal".to_owned()),
        }) {
            match bus_res {
                Ok(Some(rec)) => tracing::info!(
                    directive_id = %rec.id,
                    suspended_count = suspended.len(),
                    "dispatched L2 suspended-job self-heal directive to brain-ops"
                ),
                Ok(None) => tracing::debug!(
                    suspended_count = suspended.len(),
                    "skipped L2 self-heal dispatch because brain-ops is busy"
                ),
                Err(err) => tracing::warn!(
                    %err,
                    "failed dispatching L2 self-heal directive via DirectiveBus"
                ),
            }
            return;
        }

        match self
            .run_hub_mind_turn(
                BRAIN_OPS_SESSION_ID,
                "Autonomy L2 Self-Heal",
                prompt,
                Duration::from_secs(180),
            )
            .await
        {
            Ok(reply) => {
                tracing::info!(
                    suspended_count = suspended.len(),
                    reply_len = reply.len(),
                    "brain-ops L2 self-heal turn finished"
                );
                // If any job is still suspended after ops had already given a hint before, emit L2 notice
                if let Ok(still) = self.inner.jobs.list(JobFilter {
                    status: Some(JobStatus::Suspended),
                    limit: 5,
                    ..Default::default()
                }) {
                    for j in still {
                        if !j.ops_hint.trim().is_empty() {
                            let _ = self.inner.bus.publish_notice(NewNotice {
                                level: ServiceNoticeLevel::Warning,
                                attention_level: AttentionLevel::L2,
                                category: "autonomy_job_suspended".to_owned(),
                                title: format!("任务挂起待关注：{}", j.title),
                                detail: truncate_chars(&j.last_error, 400),
                                agent_id: HUB_AGENT_ID.to_owned(),
                                agent_name: "智能中枢".to_owned(),
                                session_id: BRAIN_OPS_SESSION_ID.to_owned(),
                                deduplicate: true,
                            });
                        }
                    }
                }
            }
            Err(err) => {
                tracing::warn!(error = %err, "brain-ops L2 self-heal turn failed");
            }
        }
    }

    /// Self-Development: wakes `brain-ops` when `GREEN` and `immediate` is idle to pick
    /// and promote the next highest-value `long_term` job into `immediate` or `scheduled`.
    pub async fn wake_mind_strategy_for_long_term(&self) {
        if self
            .inner
            .strategy_wake_in_flight
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
        {
            return;
        }
        let _guard = FlagGuard(&self.inner.strategy_wake_in_flight);

        let long_term = match self.inner.jobs.list(JobFilter {
            lane: Some(JobLane::LongTerm),
            status: Some(JobStatus::Queued),
            limit: 10,
            ..Default::default()
        }) {
            Ok(rows) if !rows.is_empty() => rows,
            _ => return,
        };

        let items: Vec<Value> = long_term
            .iter()
            .map(|j| {
                json!({
                    "job_id": j.id,
                    "agent_id": j.agent_id,
                    "title": j.title,
                    "priority": j.priority,
                    "work_dir": j.work_dir,
                    "concurrency_key": j.concurrency_key,
                    "source": j.source,
                    "prompt_excerpt": truncate_chars(&j.prompt, 400),
                })
            })
            .collect();

        let candidate_ids: Vec<String> = long_term.iter().map(|j| j.id.clone()).collect();
        let prompt = format!(
            r#"你是 Astmora 智能中枢的后台 (`brain-ops`)。
当前系统处于 `GREEN` 能量充沛态，即时执行队列 (`immediate`) 已空闲，而长期规划队列 (`long_term`) 中有以下待推进目标：

```json
{}
```

请你选出当前最有价值、可立即安全推进的 **1 个**长期目标，**直接调用 `hub_queue` 工具**将其晋升到即时队列：
`action: "promote"`, `job_id: "<id>"`, `target_lane: "immediate"`（如果需要延后执行也可 `target_lane: "scheduled"`, `delay_secs: 60`）。

完成后请调用 `directive_report(status="done", summary=...)` 记录本轮晋升结论！"#,
            serde_json::to_string_pretty(&items).unwrap_or_else(|_| "[]".to_owned())
        );

        if let Some(bus_res) = self.dispatch_via_bus(crate::hub_control::CreateDirectiveInput {
            target_brain: BRAIN_OPS_SESSION_ID.to_owned(),
            title: format!("晋升长期目标任务（{} 项候选）", long_term.len()),
            goal: prompt.clone(),
            context: Some(json!({ "candidate_job_ids": candidate_ids })),
            priority: Some(40),
            source: Some("autonomy_long_term".to_owned()),
        }) {
            match bus_res {
                Ok(Some(rec)) => tracing::info!(
                    directive_id = %rec.id,
                    candidates = long_term.len(),
                    "dispatched long_term promotion directive to brain-ops"
                ),
                Ok(None) => tracing::debug!(
                    candidates = long_term.len(),
                    "skipped long_term promotion dispatch because brain-ops is busy"
                ),
                Err(err) => tracing::warn!(
                    %err,
                    "failed dispatching long_term promotion directive via DirectiveBus"
                ),
            }
            return;
        }

        match self
            .run_hub_mind_turn(
                BRAIN_OPS_SESSION_ID,
                "Autonomy Long-Term Promotion",
                prompt,
                Duration::from_secs(120),
            )
            .await
        {
            Ok(reply) => {
                tracing::info!(
                    candidates = long_term.len(),
                    reply_len = reply.len(),
                    "brain-ops long_term promotion turn finished"
                );
            }
            Err(err) => {
                tracing::warn!(error = %err, "brain-ops long_term promotion turn failed");
            }
        }
    }

    /// Dispatch: wakes `brain-ops` for external plugin events requiring multi-step queuing.
    pub async fn dispatch_tactical_event(
        &self,
        plugin_id: &str,
        event_type: &str,
        payload: &Value,
    ) -> Result<String, String> {
        let prompt = format!(
            r#"你是 Astmora 智能中枢的后台 (`brain-ops`)。
外部插件 `{plugin_id}` 推送了事件 `{event_type}`，负载如下：
```json
{}
```
请使用 `hub_queue(action="enqueue", ...)` 将此事件拆解并派发给合适的专家 Agent（保留 `external_ref`、`callback_url`、`verify_spec`、`work_dir` 等上下文），完成后调用 `directive_report(status="done", summary=...)` 汇报派发结果。"#,
            serde_json::to_string_pretty(payload).unwrap_or_else(|_| "{}".to_owned())
        );
        if let Some(bus_res) = self.dispatch_via_bus(crate::hub_control::CreateDirectiveInput {
            target_brain: BRAIN_OPS_SESSION_ID.to_owned(),
            title: format!("外部插件事件拆单：{plugin_id}/{event_type}"),
            goal: prompt.clone(),
            context: Some(json!({ "plugin_id": plugin_id, "event_type": event_type })),
            priority: Some(70),
            source: Some("autonomy_plugin_event".to_owned()),
        }) {
            return match bus_res {
                Ok(Some(rec)) => Ok(format!("dispatched directive `{}`", rec.id)),
                Ok(None) => Ok("queued/busy: brain-ops already active".to_owned()),
                Err(err) => Err(err),
            };
        }
        self.run_hub_mind_turn(
            BRAIN_OPS_SESSION_ID,
            &format!("Plugin Event: {plugin_id}/{event_type}"),
            prompt,
            Duration::from_secs(120),
        )
        .await
    }

    async fn run_hub_mind_turn(
        &self,
        brain_sid: &str,
        focus_title: &str,
        prompt: String,
        timeout: Duration,
    ) -> Result<String, String> {
        self.inner
            .runtime
            .sessions()
            .load_or_create_hub_mind(HUB_AGENT_ID, brain_sid)
            .await
            .map_err(|e| format!("load hub mind `{brain_sid}`: {e}"))?;
        let _ = self
            .inner
            .runtime
            .sessions()
            .trim_entries_on_user_boundary(HUB_AGENT_ID, brain_sid, 12)
            .await;
        let default_goal = hub_mind_role_goal(brain_sid);
        let _ = self.inner.runtime.set_window_focus(
            HUB_AGENT_ID,
            brain_sid,
            focus_title,
            Some(default_goal),
            None,
            None,
            None,
        );
        let req = TurnRequest {
            agent_id: HUB_AGENT_ID.to_owned(),
            session_id: brain_sid.to_owned(),
            message: prompt,
            images: Vec::new(),
            model_override: None,
        };
        let outcome = tokio::time::timeout(timeout, self.inner.runtime.run_turn(req, None))
            .await
            .map_err(|_| format!("hub mind `{brain_sid}` timed out"))?
            .map_err(|e| format!("hub mind `{brain_sid}` error: {e}"))?;
        let _ = self
            .inner
            .runtime
            .sessions()
            .trim_entries_on_user_boundary(HUB_AGENT_ID, brain_sid, 12)
            .await;
        let _ = self
            .inner
            .runtime
            .clear_window_attention(HUB_AGENT_ID, brain_sid, None);
        Ok(outcome.content)
    }

    async fn deliver_callback_webhook(&self, job: &JobRecord, event: &str) {
        let url = job.callback_url.trim();
        if url.is_empty() {
            return;
        }
        let body_val = json!({
            "event": event,
            "job_id": job.id,
            "agent_id": job.agent_id,
            "lane": job.lane,
            "status": job.status,
            "title": job.title,
            "external_ref": job.external_ref,
            "attempt_count": job.attempt_count,
            "golden_sample": job.golden_sample,
            "failure_class": job.failure_class,
            "last_error": truncate_chars(&job.last_error, 1000),
            "result_summary": truncate_chars(&job.result_summary, 1500),
            "verify_output": truncate_chars(&job.verify_output, 1000),
            "injected_gene_ids": job.injected_gene_ids,
            "finished_at": job.finished_at,
            "timestamp": Utc::now().to_rfc3339(),
        });
        let raw = serde_json::to_vec(&body_val).unwrap_or_default();
        let mut req = self
            .inner
            .http_client
            .post(url)
            .header("Content-Type", "application/json")
            .header("X-Astmora-Event", event);
        if !job.callback_secret.trim().is_empty() {
            let sig = hmac_sha256_hex(job.callback_secret.trim().as_bytes(), &raw);
            req = req.header("X-Astmora-Signature-256", format!("sha256={sig}"));
        }
        match req.body(raw).send().await {
            Ok(resp) => {
                tracing::info!(
                    job_id = %job.id,
                    event = %event,
                    url = %url,
                    status = resp.status().as_u16(),
                    "delivered autonomy callback webhook"
                );
            }
            Err(err) => {
                tracing::warn!(
                    job_id = %job.id,
                    event = %event,
                    url = %url,
                    error = %err,
                    "failed to deliver autonomy callback webhook"
                );
            }
        }
    }
}

fn wake_cooldown_secs() -> u64 {
    std::env::var("ASTMORA_AUTONOMY_WAKE_COOLDOWN_SECS")
        .ok()
        .and_then(|s| s.parse::<u64>().ok())
        .filter(|v| *v >= 3 && *v <= 3600)
        .unwrap_or(15)
}

fn resolve_job_work_dir(workspace_root: &Path, work_dir: &str) -> PathBuf {
    let trimmed = work_dir.trim();
    if trimmed.is_empty() {
        return workspace_root.to_path_buf();
    }
    let pb = PathBuf::from(trimmed);
    if pb.is_absolute() {
        pb
    } else {
        workspace_root.join(pb)
    }
}

fn build_job_execution_prompt(
    job: &JobRecord,
    resolved_work_dir: &Path,
    genes: &[super::fitness::GeneRecord],
) -> String {
    let mut parts: Vec<String> = Vec::new();

    if !genes.is_empty() {
        let mut block = String::from(
            "【系统已验证进化基因 / 强制工程规范 — 请在实现时严格遵循以下从历史实战中沉淀的规则】\n",
        );
        for g in genes {
            block.push_str(&format!(
                "- [gene:{}] **{}** ({}): {}\n",
                g.gene_id, g.title, g.target_scope, g.content_markdown
            ));
        }
        parts.push(block);
    }

    if !job.ops_hint.trim().is_empty() {
        parts.push(format!(
            "【中枢后台 (`brain-ops`) 根因诊断与修复指导 — 请务必按此修复】\n{}",
            job.ops_hint.trim()
        ));
    }

    if job.attempt_count >= 2 && (!job.last_error.trim().is_empty() || !job.verify_output.trim().is_empty()) {
        let diag = if !job.verify_output.trim().is_empty() {
            &job.verify_output
        } else {
            &job.last_error
        };
        parts.push(format!(
            "【第 {} 次尝试 — 上次提交未通过客观校验 (`{}`)】\n以下是系统校验器的真实输出，请精准定位问题并直接修复，完成后再结束本轮：\n```\n{}\n```",
            job.attempt_count,
            job.failure_class,
            truncate_chars(diag, 1800)
        ));
    }

    if !job.work_dir.trim().is_empty() {
        parts.push(format!(
            "【工作目录】`{}`（所有文件读写与命令执行均应在此目录下进行）",
            resolved_work_dir.display()
        ));
    }

    parts.push(job.prompt.clone());
    parts.join("\n\n")
}

fn truncate_chars(s: &str, max_chars: usize) -> String {
    let t = s.trim();
    if t.chars().count() <= max_chars {
        return t.to_owned();
    }
    let head: String = t.chars().take(max_chars).collect();
    format!("{head}...")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RuntimeFailureDecision {
    Retry { backoff_secs: u64, refund_attempt: bool },
    Suspend,
}

fn classify_turn_timeout_failure(prev_error_sig: &str) -> FailureClass {
    if prev_error_sig == "turn_timeout" {
        FailureClass::SameErrorLoop
    } else {
        FailureClass::RuntimeError
    }
}

fn decide_runtime_failure(
    fc: FailureClass,
    attempt_count: u32,
    max_retries: u32,
) -> RuntimeFailureDecision {
    if fc == FailureClass::TransientInfra && attempt_count < max_retries.saturating_add(2) {
        return RuntimeFailureDecision::Retry {
            backoff_secs: compute_backoff_secs(attempt_count, fc),
            refund_attempt: false,
        };
    }
    if fc == FailureClass::SameErrorLoop || attempt_count >= max_retries {
        RuntimeFailureDecision::Suspend
    } else {
        RuntimeFailureDecision::Retry {
            backoff_secs: compute_backoff_secs(attempt_count, fc),
            refund_attempt: false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn turn_timeout_classifies_first_as_runtime_error_and_repeat_as_same_error_loop() {
        assert_eq!(classify_turn_timeout_failure(""), FailureClass::RuntimeError);
        assert_eq!(
            classify_turn_timeout_failure("other_sig"),
            FailureClass::RuntimeError
        );
        assert_eq!(
            classify_turn_timeout_failure("turn_timeout"),
            FailureClass::SameErrorLoop
        );
    }

    #[test]
    fn transient_infra_retries_are_bounded_without_attempt_refund() {
        for attempt in 1..=3 {
            match decide_runtime_failure(FailureClass::TransientInfra, attempt, 2) {
                RuntimeFailureDecision::Retry {
                    backoff_secs,
                    refund_attempt,
                } => {
                    assert!(backoff_secs > 0);
                    assert!(
                        !refund_attempt,
                        "refund_attempt must stay false so retries converge (attempt={attempt})"
                    );
                }
                RuntimeFailureDecision::Suspend => {
                    panic!("expected bounded retry at attempt {attempt}");
                }
            }
        }
        assert_eq!(
            decide_runtime_failure(FailureClass::TransientInfra, 4, 2),
            RuntimeFailureDecision::Suspend
        );
    }

    #[test]
    fn runtime_error_and_same_error_loop_suspend_promptly() {
        assert!(matches!(
            decide_runtime_failure(FailureClass::RuntimeError, 1, 2),
            RuntimeFailureDecision::Retry {
                refund_attempt: false,
                ..
            }
        ));
        assert_eq!(
            decide_runtime_failure(FailureClass::RuntimeError, 2, 2),
            RuntimeFailureDecision::Suspend
        );
        assert_eq!(
            decide_runtime_failure(FailureClass::SameErrorLoop, 1, 2),
            RuntimeFailureDecision::Suspend
        );
    }
}
