//! Layer 0 + Layer 1 + Layer 2 Runtime Kernel:
//! 0-Token Job Pump, Gene Injection, Objective Verification, Backoff/Suspension,
//! Signed Callback Webhooks, and Event-Driven Hub Brain Wakeups (`brain-ops`).

use std::{
    collections::{HashMap, HashSet},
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
const SLOW_TICK_INTERVAL: Duration = Duration::from_secs(15);
const SYSTEMIC_FEEDBACK_SCAN_INTERVAL: Duration = Duration::from_secs(600);
const MAX_OPS_HEAL_ATTEMPTS_PER_JOB: u32 = 2;

pub type DirectiveDispatcher = Arc<
    dyn Fn(
            crate::hub_control::CreateDirectiveInput,
        ) -> Result<Option<crate::hub_control::HubDirectiveRecord>, String>
        + Send
        + Sync,
>;

pub type RouterQuotaProbe = Arc<dyn Fn() -> bool + Send + Sync>;

pub type FeedbackEscalator =
    Arc<dyn Fn(crate::hub_control::SubmitFeedbackInput) + Send + Sync>;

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
    pump_started: AtomicBool,
    evolution_in_flight: AtomicBool,
    companion_in_flight: AtomicBool,
    ops_wake_in_flight: AtomicBool,
    strategy_wake_in_flight: AtomicBool,
    /// Mirror of `HubAutonomyPolicy::enabled` governing proactive hub wakeups (4a/4b/4c/4d).
    autonomy_enabled: AtomicBool,
    /// Mirror of `HubAutonomyPolicy::allow_self_evolution` governing automatic 4b evolution.
    allow_self_evolution: AtomicBool,
    /// Default-off mirror of `HubAutonomyPolicy::auto_promote_long_term`. Pump 4c only
    /// wakes `brain-ops` to promote `long_term` jobs when this is explicitly `true`.
    auto_promote_long_term: AtomicBool,
    busy_agents: Mutex<HashSet<String>>,
    busy_keys: Mutex<HashSet<String>>,
    last_ops_wake: Mutex<Option<Instant>>,
    last_strategy_wake: Mutex<Option<Instant>>,
    last_evolve_wake: Mutex<Option<Instant>>,
    last_slow_tick: Mutex<Option<Instant>>,
    last_feedback_scan: Mutex<Option<Instant>>,
    /// Tracks L2 self-heal dispatch count & last wake timestamp per suspended `job_id`.
    ops_heal_state: Mutex<HashMap<String, (u32, Instant)>>,
    /// Suspended jobs already escalated to human via L2 AttentionBus notice (deduped).
    escalated_suspended_jobs: Mutex<HashSet<String>>,
    evolve_consecutive_failures: AtomicU32,
    directive_dispatcher: std::sync::RwLock<Option<DirectiveDispatcher>>,
    router_quota_probe: std::sync::RwLock<Option<RouterQuotaProbe>>,
    feedback_escalator: std::sync::RwLock<Option<FeedbackEscalator>>,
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
                pump_started: AtomicBool::new(false),
                evolution_in_flight: AtomicBool::new(false),
                companion_in_flight: AtomicBool::new(false),
                ops_wake_in_flight: AtomicBool::new(false),
                strategy_wake_in_flight: AtomicBool::new(false),
                autonomy_enabled: AtomicBool::new(true),
                allow_self_evolution: AtomicBool::new(true),
                auto_promote_long_term: AtomicBool::new(false),
                busy_agents: Mutex::new(HashSet::new()),
                busy_keys: Mutex::new(HashSet::new()),
                last_ops_wake: Mutex::new(None),
                last_strategy_wake: Mutex::new(None),
                last_evolve_wake: Mutex::new(None),
                last_slow_tick: Mutex::new(None),
                last_feedback_scan: Mutex::new(None),
                ops_heal_state: Mutex::new(HashMap::new()),
                escalated_suspended_jobs: Mutex::new(HashSet::new()),
                evolve_consecutive_failures: AtomicU32::new(0),
                directive_dispatcher: std::sync::RwLock::new(None),
                router_quota_probe: std::sync::RwLock::new(None),
                feedback_escalator: std::sync::RwLock::new(None),
            }),
        })
    }

    pub fn attach_directive_dispatcher(&self, dispatcher: DirectiveDispatcher) {
        if let Ok(mut guard) = self.inner.directive_dispatcher.write() {
            *guard = Some(dispatcher);
        }
    }

    pub fn attach_router_quota_probe(&self, probe: RouterQuotaProbe) {
        if let Ok(mut guard) = self.inner.router_quota_probe.write() {
            *guard = Some(probe);
        }
    }

    pub fn attach_feedback_escalator(&self, escalator: FeedbackEscalator) {
        if let Ok(mut guard) = self.inner.feedback_escalator.write() {
            *guard = Some(escalator);
        }
    }

    /// Keep autonomy pump switches synchronized with `HubAutonomyPolicy`.
    pub fn sync_policy_flags(
        &self,
        autonomy_enabled: bool,
        allow_self_evolution: bool,
        auto_promote_long_term: bool,
    ) {
        self.inner
            .autonomy_enabled
            .store(autonomy_enabled, Ordering::SeqCst);
        self.inner
            .allow_self_evolution
            .store(allow_self_evolution, Ordering::SeqCst);
        self.inner
            .auto_promote_long_term
            .store(auto_promote_long_term, Ordering::SeqCst);
    }

    pub fn autonomy_enabled(&self) -> bool {
        self.inner.autonomy_enabled.load(Ordering::SeqCst)
    }

    pub fn allow_self_evolution(&self) -> bool {
        self.inner.allow_self_evolution.load(Ordering::SeqCst)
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

    /// Single source of truth for draining / shadow-mode suspension: always reads `Runtime`
    /// lifecycle state so upgrade drains and dual-env shadow slots immediately halt background work.
    pub fn is_draining(&self) -> bool {
        self.inner.runtime.is_draining() || self.inner.runtime.is_shadow_mode()
    }

    pub fn sensor_snapshot(&self) -> AutonomySensorSnapshot {
        let router_quota_restricted = self
            .inner
            .router_quota_probe
            .read()
            .ok()
            .and_then(|g| g.clone())
            .is_some_and(|probe| probe());
        collect_sensor_snapshot(
            &self.inner.db,
            &self.inner.jobs,
            self.is_draining(),
            router_quota_restricted,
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
        if self.is_draining() {
            return;
        }

        // 1. Promote due scheduled jobs & collect 0-Token homeostasis sensor snapshot off the async worker.
        let kernel_snap = self.clone();
        let (promoted_count, sensor) = match tokio::task::spawn_blocking(move || {
            let promoted = kernel_snap
                .inner
                .jobs
                .promote_due_scheduled(Utc::now())
                .map(|v| v.len())
                .unwrap_or(0);
            let snap = kernel_snap.sensor_snapshot();
            (promoted, snap)
        })
        .await
        {
            Ok(res) => res,
            Err(_) => return,
        };
        if promoted_count > 0 {
            tracing::info!(
                count = promoted_count,
                "autonomy pump promoted due scheduled jobs to immediate"
            );
        }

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

        // 4. Event-driven Brain Wakeups (policy-gated & cooldown-gated, 0-Token triggered)
        if !self.autonomy_enabled() || self.is_draining() {
            return;
        }
        let cooldown = Duration::from_secs(wake_cooldown_secs());

        // 4a. L2 Self-Healing: wake `brain-ops` if suspended jobs exist (NEVER in EnergyState::Red
        // when all LLMs are degraded, and gated by per-job attempt caps + exponential backoff).
        if sensor.queues.suspended > 0 && sensor.energy != EnergyState::Red {
            let min_ops_cooldown = cooldown.max(Duration::from_secs(60));
            let can_wake = self
                .inner
                .last_ops_wake
                .lock()
                .ok()
                .map(|g| g.map(|t| t.elapsed() >= min_ops_cooldown).unwrap_or(true))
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

        // Slow-cadence DB evaluations (gene fitness settlement, chat signal scan, companion rhythm)
        // run at most once per `SLOW_TICK_INTERVAL` (15s) inside `spawn_blocking` instead of
        // contending on `SharedSqlite` every 2s.
        let run_slow_tick = self
            .inner
            .last_slow_tick
            .lock()
            .ok()
            .map(|mut g| {
                let due = g.map(|t| t.elapsed() >= SLOW_TICK_INTERVAL).unwrap_or(true);
                if due {
                    *g = Some(Instant::now());
                }
                due
            })
            .unwrap_or(false);

        if run_slow_tick {
            let k_slow = self.clone();
            let check_chat_signals = self.allow_self_evolution()
                && sensor.energy == EnergyState::Green
                && sensor.queues.golden_unharvested == 0;
            let check_companion = sensor.energy == EnergyState::Green
                && !self.inner.companion_in_flight.load(Ordering::SeqCst)
                && !self
                    .inner
                    .runtime
                    .is_session_active(HUB_AGENT_ID, MAIN_SESSION_ID);
            let check_feedback_scan = self
                .inner
                .last_feedback_scan
                .lock()
                .ok()
                .map(|mut g| {
                    let due = g
                        .map(|t| t.elapsed() >= SYSTEMIC_FEEDBACK_SCAN_INTERVAL)
                        .unwrap_or(true);
                    if due {
                        *g = Some(Instant::now());
                    }
                    due
                })
                .unwrap_or(false)
                && self
                    .inner
                    .feedback_escalator
                    .read()
                    .ok()
                    .is_some_and(|g| g.is_some());
            let now_utc = Utc::now();
            if let Ok((
                unblocked_jobs,
                recovered_orphans,
                rolled_back,
                has_chat_signals,
                companion_moment,
                systemic_candidates,
            )) = tokio::task::spawn_blocking(move || {
                let unblocked = k_slow.reconcile_dirty_repo_blocked_jobs();
                let orphans = k_slow.reconcile_orphaned_running_jobs(now_utc);
                let rolled_back = k_slow
                    .inner
                    .fitness
                    .settle_guide_gene_fitness(&k_slow.inner.runtime, &k_slow.inner.experiences)
                    .unwrap_or_default();
                let chat_sig =
                    check_chat_signals && evolution::has_pending_chat_signals(&k_slow.inner.db);
                let moment = if check_companion {
                    let tz = companion::resolve_owner_tz_offset_for_workspace(
                        &k_slow.inner.workspace_root,
                    );
                    let activity = companion::collect_owner_activity_with_tz(
                        &k_slow.inner.db,
                        now_utc,
                        tz,
                    );
                    companion::evaluate_companion_moment_with_tz(&activity, now_utc, tz)
                } else {
                    None
                };
                let fb_candidates = if check_feedback_scan {
                    crate::hub_control::feedback::detect_systemic_feedback_candidates(
                        &k_slow.inner.db,
                    )
                } else {
                    Vec::new()
                };
                (unblocked, orphans, rolled_back, chat_sig, moment, fb_candidates)
            })
            .await
            {
                if !unblocked_jobs.is_empty() {
                    tracing::info!(
                        jobs = ?unblocked_jobs,
                        "autonomy self-heal unblocked dirty_repo_guard job(s) after worktree became clean"
                    );
                }
                if !recovered_orphans.is_empty() {
                    tracing::warn!(
                        jobs = ?recovered_orphans,
                        "autonomy self-heal recovered orphaned running/verifying job(s) to clear stuck lane"
                    );
                }
                if !systemic_candidates.is_empty() {
                    if let Some(cb) = self
                        .inner
                        .feedback_escalator
                        .read()
                        .ok()
                        .and_then(|g| g.clone())
                    {
                        for candidate in systemic_candidates {
                            cb(candidate);
                        }
                    }
                }
                if !rolled_back.is_empty() {
                    tracing::warn!(
                        rolled_back = ?rolled_back,
                        "autonomy v3 auto-rolled back regressed GUIDE.md gene(s)"
                    );
                }
                // 4b. Self-Evolution: when enabled & GREEN and unharvested golden_samples OR chat
                // frictions/corrections exist, run Hub 2-Step Evolution.
                let has_job_golden = sensor.queues.golden_unharvested > 0;
                if self.allow_self_evolution()
                    && sensor.energy == EnergyState::Green
                    && (has_job_golden || has_chat_signals)
                {
                    let fail_streak =
                        self.inner.evolve_consecutive_failures.load(Ordering::Relaxed);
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
                                    k.inner
                                        .evolve_consecutive_failures
                                        .store(0, Ordering::Relaxed);
                                    if run.status == "noop" {
                                        tracing::debug!(
                                            run_id = %run.id,
                                            trigger,
                                            status = %run.status,
                                            "autonomy v3 hub evolution cycle settled with noop"
                                        );
                                    } else {
                                        tracing::info!(
                                            run_id = %run.id,
                                            trigger,
                                            status = %run.status,
                                            gene_id = ?run.gene_id,
                                            "autonomy v3 hub evolution cycle completed"
                                        );
                                    }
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

                // 4d. Shaniu Companion Life-Rhythm Check (0-Token presence/tact evaluator)
                if let Some(moment) = companion_moment {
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

        // 4c. Self-Development (owner-gated via `HubAutonomyPolicy::auto_promote_long_term`,
        // default OFF): when GREEN, idle immediate queue, and non-empty long_term queue,
        // wake `brain-ops` to pick & promote the next valuable long_term job.
        if self.auto_promote_long_term()
            && sensor.energy == EnergyState::Green
            && sensor.queues.immediate_queued == 0
            && sensor.queues.running == 0
            && sensor.queues.verifying == 0
            && sensor.queues.long_term_queued > 0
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
    }

    /// 0-Token self-healing: automatically unblocks `dirty_repo_guard` jobs once their git repo
    /// has 0 uncommitted changes so strategy/evolution code jobs never stay stranded in `blocked`.
    fn reconcile_dirty_repo_blocked_jobs(&self) -> Vec<String> {
        let Ok(blocked) = self.inner.jobs.list(JobFilter {
            status: Some(JobStatus::Blocked),
            limit: 16,
            ..Default::default()
        }) else {
            return Vec::new();
        };
        let mut unblocked = Vec::new();
        for job in blocked {
            if !job.last_error.starts_with("dirty_repo_guard:") || job.work_dir.trim().is_empty() {
                continue;
            }
            let resolved = resolve_job_work_dir(&self.inner.workspace_root, &job.work_dir);
            if count_git_dirty_files(&resolved) == Some(0)
                && self
                    .inner
                    .jobs
                    .requeue_unblocked_dirty_repo_job(&job.id)
                    .unwrap_or(false)
            {
                unblocked.push(job.id);
            }
        }
        unblocked
    }

    /// 0-Token live watchdog: detects DB rows left in `running`/`verifying` for > 60s when no
    /// in-process lease (`busy_agents`) and no active runtime session owns them, requeuing them
    /// so an unexpected panic/crash cannot permanently deadlock that agent's queue lane.
    fn reconcile_orphaned_running_jobs(&self, now_utc: chrono::DateTime<Utc>) -> Vec<String> {
        let mut candidates = self
            .inner
            .jobs
            .list(JobFilter {
                status: Some(JobStatus::Running),
                limit: 16,
                ..Default::default()
            })
            .unwrap_or_default();
        if let Ok(verifying) = self.inner.jobs.list(JobFilter {
            status: Some(JobStatus::Verifying),
            limit: 16,
            ..Default::default()
        }) {
            candidates.extend(verifying);
        }
        if candidates.is_empty() {
            return Vec::new();
        }
        let busy_snap: HashSet<String> = self
            .inner
            .busy_agents
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default();
        let mut recovered = Vec::new();
        for job in candidates {
            if busy_snap.contains(&job.agent_id) {
                continue;
            }
            if let Some(sid) = job.session_id.as_deref() {
                if !sid.is_empty() && self.inner.runtime.is_session_active(&job.agent_id, sid) {
                    continue;
                }
            }
            let stale = chrono::DateTime::parse_from_rfc3339(&job.updated_at)
                .map(|dt| (now_utc - dt.with_timezone(&Utc)).num_seconds() >= 60)
                .unwrap_or(false);
            if !stale {
                continue;
            }
            if self
                .inner
                .jobs
                .recover_orphaned_running_job(&job.id)
                .unwrap_or(false)
            {
                recovered.push(job.id);
            }
        }
        recovered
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

        let all_suspended = match self.inner.jobs.list(JobFilter {
            status: Some(JobStatus::Suspended),
            limit: 12,
            ..Default::default()
        }) {
            Ok(rows) if !rows.is_empty() => rows,
            _ => {
                if let Ok(mut map) = self.inner.ops_heal_state.lock() {
                    map.clear();
                }
                if let Ok(mut set) = self.inner.escalated_suspended_jobs.lock() {
                    set.clear();
                }
                return;
            }
        };

        let live_ids: HashSet<&str> = all_suspended.iter().map(|j| j.id.as_str()).collect();
        if let Ok(mut map) = self.inner.ops_heal_state.lock() {
            map.retain(|id, _| live_ids.contains(id.as_str()));
        }
        if let Ok(mut set) = self.inner.escalated_suspended_jobs.lock() {
            set.retain(|id| live_ids.contains(id.as_str()));
        }

        // Partition suspended jobs into:
        // - Already hinted or exhausted L2 attempts -> escalate once to human via L2 notice, stop spinning LLM.
        // - Eligible for L2 diagnosis (respecting per-job exponential backoff).
        let now = Instant::now();
        let base_retry_secs = wake_cooldown_secs().max(60);
        let mut eligible: Vec<JobRecord> = Vec::new();
        for job in all_suspended {
            let (attempts, last_at) = self
                .inner
                .ops_heal_state
                .lock()
                .ok()
                .and_then(|m| m.get(&job.id).copied())
                .unwrap_or((0, now));
            let already_hinted_and_failed = !job.ops_hint.trim().is_empty() && attempts >= 1;
            if already_hinted_and_failed || attempts >= MAX_OPS_HEAL_ATTEMPTS_PER_JOB {
                let first_escalation = self
                    .inner
                    .escalated_suspended_jobs
                    .lock()
                    .ok()
                    .is_some_and(|mut set| set.insert(job.id.clone()));
                if first_escalation {
                    let _ = self.inner.bus.publish_notice(NewNotice {
                        level: ServiceNoticeLevel::Warning,
                        attention_level: AttentionLevel::L2,
                        category: "autonomy_job_suspended".to_owned(),
                        title: format!("任务挂起待人工关注：{}", job.title),
                        detail: truncate_chars(&job.last_error, 400),
                        agent_id: HUB_AGENT_ID.to_owned(),
                        agent_name: "智能中枢".to_owned(),
                        session_id: BRAIN_OPS_SESSION_ID.to_owned(),
                        deduplicate: true,
                    });
                    if let Some(cb) = self
                        .inner
                        .feedback_escalator
                        .read()
                        .ok()
                        .and_then(|g| g.clone())
                    {
                        cb(crate::hub_control::SubmitFeedbackInput {
                            title: format!("后台任务自愈耗尽挂起：{}", job.title),
                            detail: format!(
                                "任务 `{}`（归属智能体 `{}`，已尝试 {} 次）经 L2 自愈仍持续失败并挂起。\n最后错误：{}",
                                job.id,
                                job.agent_id,
                                job.attempt_count,
                                truncate_chars(&job.last_error, 600)
                            ),
                            category: Some("infra".to_owned()),
                            severity: Some("p1".to_owned()),
                            fingerprint: Some(format!(
                                "autonomy:suspended:{}:{}",
                                job.agent_id,
                                job.error_sig.trim()
                            )),
                            project: None,
                            evidence: Some(json!({
                                "job_id": job.id,
                                "agent_id": job.agent_id,
                                "error_sig": job.error_sig,
                                "work_dir": job.work_dir,
                            })),
                            reporter_agent_id: "system".to_owned(),
                            reporter_name: "系统稳态守卫".to_owned(),
                            existing_group_seq: None,
                        });
                    }
                }
                continue;
            }
            if attempts > 0 {
                let backoff = Duration::from_secs(
                    (base_retry_secs.saturating_mul(1u64 << attempts.min(4))).min(1800),
                );
                if now.duration_since(last_at) < backoff {
                    continue;
                }
            }
            eligible.push(job);
            if eligible.len() >= 6 {
                break;
            }
        }
        if eligible.is_empty() {
            return;
        }
        let suspended = eligible;
        let record_heal_attempt_dispatched = || {
            let dispatched_at = Instant::now();
            if let Ok(mut map) = self.inner.ops_heal_state.lock() {
                for j in &suspended {
                    let entry = map.entry(j.id.clone()).or_insert((0, dispatched_at));
                    entry.0 = entry.0.saturating_add(1);
                    entry.1 = dispatched_at;
                }
            }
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
            agent_id: Some(HUB_AGENT_ID.to_owned()),
            target_brain: BRAIN_OPS_SESSION_ID.to_owned(),
            title: format!("L2 自愈挂起任务（{} 项）", suspended.len()),
            goal: prompt.clone(),
            context: Some(json!({ "suspended_job_ids": suspended_ids })),
            priority: Some(75),
            source: Some("autonomy_ops_heal".to_owned()),
        }) {
            match bus_res {
                Ok(Some(rec)) => {
                    record_heal_attempt_dispatched();
                    tracing::info!(
                        directive_id = %rec.id,
                        suspended_count = suspended.len(),
                        "dispatched L2 suspended-job self-heal directive to brain-ops"
                    );
                }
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

        record_heal_attempt_dispatched();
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
            agent_id: Some(HUB_AGENT_ID.to_owned()),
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
            agent_id: Some(HUB_AGENT_ID.to_owned()),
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

    #[tokio::test]
    async fn wake_mind_ops_does_not_burn_heal_attempts_when_brain_ops_is_busy() {
        use std::sync::atomic::AtomicBool;
        use tempfile::tempdir;

        let dir = tempdir().unwrap();
        let ws_root = dir.path().to_path_buf();
        let data_dir = ws_root.join(".data");
        let paths = astmora_core::domain::DataPaths::from_data_dir(data_dir.clone());
        let shared_db = astmora_core::domain::open_shared_in_memory().unwrap();
        let agents = astmora_core::domain::AgentStore::new(paths.clone());
        agents.ensure_hub_bootstrapped().unwrap();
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
            &ws_root,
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
            runtime,
            lib.state().experiences.clone(),
            bus,
            ws_root,
        )
        .unwrap();

        let enq = kernel
            .jobs()
            .enqueue(super::super::jobs::EnqueueJobInput {
                agent_id: HUB_AGENT_ID.to_owned(),
                lane: Some("immediate".to_owned()),
                title: "Stuck compile job".to_owned(),
                prompt: "fix build".to_owned(),
                ..Default::default()
            })
            .unwrap();
        let claimed = kernel
            .jobs()
            .claim_next_runnable(&HashSet::new(), &HashSet::new())
            .unwrap()
            .unwrap();
        assert_eq!(claimed.id, enq.job.id);
        kernel
            .jobs()
            .mark_suspended(&claimed.id, "same_error_loop", "sig_1", "compile err", "err")
            .unwrap();

        let brain_busy = Arc::new(AtomicBool::new(true));
        let busy_flag = brain_busy.clone();
        kernel.attach_directive_dispatcher(Arc::new(move |input| {
            if busy_flag.load(Ordering::SeqCst) {
                Ok(None)
            } else {
                Ok(Some(crate::hub_control::HubDirectiveRecord {
                    id: "dir_test_heal".to_owned(),
                    agent_id: input.agent_id.unwrap_or_else(|| HUB_AGENT_ID.to_owned()),
                    target_brain: input.target_brain,
                    title: input.title,
                    goal: input.goal,
                    context: input.context.unwrap_or_else(|| json!({})),
                    priority: input.priority.unwrap_or(75),
                    source: input.source.unwrap_or_default(),
                    status: crate::hub_control::DirectiveStatus::Queued,
                    result_summary: String::new(),
                    artifacts: Vec::new(),
                    last_error: String::new(),
                    created_at: Utc::now().to_rfc3339(),
                    started_at: None,
                    finished_at: None,
                    updated_at: Utc::now().to_rfc3339(),
                }))
            }
        }));

        // Simulate 3 busy ticks (> MAX_OPS_HEAL_ATTEMPTS_PER_JOB): zero heal attempts may be burned.
        for _ in 0..3 {
            kernel.wake_mind_ops_for_suspended().await;
        }
        assert!(
            kernel.inner.ops_heal_state.lock().unwrap().is_empty(),
            "busy brain-ops ticks must not burn per-job heal attempts"
        );
        assert!(
            kernel.inner.escalated_suspended_jobs.lock().unwrap().is_empty(),
            "job must not be escalated to human without running a single L2 heal attempt"
        );

        // Once brain-ops becomes idle, the first real dispatch increments attempt count to 1.
        brain_busy.store(false, Ordering::SeqCst);
        kernel.wake_mind_ops_for_suspended().await;
        assert_eq!(
            kernel
                .inner
                .ops_heal_state
                .lock()
                .unwrap()
                .get(&claimed.id)
                .map(|(n, _)| *n),
            Some(1)
        );
    }

    #[tokio::test]
    async fn self_heal_reconciles_dirty_repo_blocked_and_orphaned_running_jobs() {
        use tempfile::tempdir;

        let dir = tempdir().unwrap();
        let ws_root = dir.path().to_path_buf();
        let repo_dir = ws_root.join("clean-repo");
        std::fs::create_dir_all(&repo_dir).unwrap();
        let git_ok = std::process::Command::new("git")
            .arg("init")
            .current_dir(&repo_dir)
            .status()
            .is_ok_and(|s| s.success());
        assert!(git_ok, "git init failed");

        let data_dir = ws_root.join(".data");
        let paths = astmora_core::domain::DataPaths::from_data_dir(data_dir.clone());
        let shared_db = astmora_core::domain::open_shared_in_memory().unwrap();
        let agents = astmora_core::domain::AgentStore::new(paths.clone());
        agents.ensure_hub_bootstrapped().unwrap();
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
            &ws_root,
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
            shared_db.clone(),
            runtime,
            lib.state().experiences.clone(),
            bus,
            ws_root,
        )
        .unwrap();

        // 1. Job blocked by dirty_repo_guard auto-unblocks once git repo is clean.
        let j_blk = kernel
            .jobs()
            .enqueue(super::super::jobs::EnqueueJobInput {
                agent_id: "proj-clean".to_owned(),
                lane: Some("immediate".to_owned()),
                title: "Dirty repo guarded job".to_owned(),
                prompt: "work".to_owned(),
                work_dir: Some("clean-repo".to_owned()),
                ..Default::default()
            })
            .unwrap()
            .job;
        kernel
            .jobs()
            .mark_blocked(&j_blk.id, "dirty_repo_guard: 3 uncommitted changes in clean-repo")
            .unwrap();
        let unblocked = kernel.reconcile_dirty_repo_blocked_jobs();
        assert_eq!(unblocked, vec![j_blk.id.clone()]);
        let reloaded_blk = kernel.jobs().get(&j_blk.id).unwrap().unwrap();
        assert_eq!(reloaded_blk.status, JobStatus::Queued);

        // 2. Orphaned running job (>60s stale with no live lease/session) is auto-recovered.
        let j_orp = kernel
            .jobs()
            .enqueue(super::super::jobs::EnqueueJobInput {
                agent_id: "proj-orphan".to_owned(),
                lane: Some("immediate".to_owned()),
                title: "Orphaned job".to_owned(),
                prompt: "work".to_owned(),
                ..Default::default()
            })
            .unwrap()
            .job;
        let claimed = kernel
            .jobs()
            .claim_next_runnable(&HashSet::new(), &HashSet::new())
            .unwrap()
            .unwrap();
        assert!(claimed.id == j_blk.id || claimed.id == j_orp.id);
        let target_orphan_id = claimed.id;
        let stale_ts = (Utc::now() - chrono::Duration::seconds(120)).to_rfc3339();
        {
            let conn = shared_db.lock().unwrap();
            conn.execute(
                "UPDATE jobs SET updated_at = ?1 WHERE id = ?2",
                rusqlite::params![stale_ts, target_orphan_id],
            )
            .unwrap();
        }
        let recovered = kernel.reconcile_orphaned_running_jobs(Utc::now());
        assert_eq!(recovered, vec![target_orphan_id.clone()]);
        let reloaded_orp = kernel.jobs().get(&target_orphan_id).unwrap().unwrap();
        assert_eq!(reloaded_orp.status, JobStatus::Queued);
    }
}
