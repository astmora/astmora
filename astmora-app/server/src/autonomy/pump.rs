//! Layer 0 + Layer 1 + Layer 2 Runtime Kernel:
//! 0-Token Job Pump, Gene Injection, Objective Verification, Backoff/Suspension,
//! Signed Callback Webhooks, and Event-Driven Hub Brain Wakeups (`brain-ops`).

use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicU8, Ordering},
        Arc, Mutex,
    },
    time::{Duration, Instant},
};

use chrono::Utc;
use serde_json::{json, Value};

use astmora_core::{
    domain::{
        HotSession, SessionEngine, SessionKind, SessionStatus, SharedSqlite,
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
    evolution::{self, EvolutionMode, EvolutionRunRecord},
    fitness::{FitnessDailySnapshot, GeneStore},
    jobs::{JobFilter, JobLane, JobRecord, JobStatus, JobStore},
    proposals::{
        resolve_proposal_target_agent_with_hint, EvolutionProposalRecord, ProposalStore,
        SubmitProposalInput,
    },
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
const STARTUP_EVOLUTION_GRACE: Duration = Duration::from_secs(45);
const SPECIALIST_REFLECT_GLOBAL_SPACING: Duration = Duration::from_secs(120);
const MAX_OPS_HEAL_ATTEMPTS_PER_JOB: u32 = 2;
const COMPANION_FAIL_BACKOFF_BASE_SECS: u64 = 300;
const COMPANION_FAIL_BACKOFF_MAX_SECS: u64 = 3600;
/// Suppress identical `(event_type, slug, studio_project_id)` Studio webhooks arriving within
/// 30s (e.g., automatic `studio_create_snapshot` hook immediately followed by an explicit PM
/// `studio_trigger_workflow_event` call).
const STUDIO_EVENT_DEDUP_WINDOW: Duration = Duration::from_secs(30);

fn companion_failure_backoff_secs(consecutive_failures: u32) -> u64 {
    if consecutive_failures == 0 {
        return 0;
    }
    let exp = consecutive_failures.saturating_sub(1).min(4);
    COMPANION_FAIL_BACKOFF_BASE_SECS
        .saturating_mul(1u64 << exp)
        .min(COMPANION_FAIL_BACKOFF_MAX_SECS)
}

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

pub type ProposalNotifier = Arc<dyn Fn(&EvolutionProposalRecord) + Send + Sync>;

pub type FeedbackGroupPoller = Arc<dyn Fn() + Send + Sync>;

/// Callback to broadcast Studio software-delivery milestones into the project's dedicated
/// `local_chat` collaboration group (`[project:<slug>]`).
pub type ProjectGroupNotifier = Arc<dyn Fn(String, String, String, Value) + Send + Sync>;

#[derive(Clone)]
pub struct AutonomyKernel {
    inner: Arc<AutonomyInner>,
}

struct AutonomyInner {
    db: SharedSqlite,
    jobs: JobStore,
    fitness: GeneStore,
    proposals: ProposalStore,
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
    /// Mirror of `HubAutonomyPolicy::proactive_patrol_*` governing idle back-brain evolution patrols.
    proactive_patrol_enabled: AtomicBool,
    proactive_patrol_idle_mins: AtomicU64,
    proactive_patrol_daily_cap: AtomicU32,
    evolution_mode: AtomicU8,
    busy_agents: Mutex<HashSet<String>>,
    busy_keys: Mutex<HashSet<String>>,
    last_ops_wake: Mutex<Option<Instant>>,
    last_strategy_wake: Mutex<Option<Instant>>,
    last_evolve_wake: Mutex<Option<Instant>>,
    last_slow_tick: Mutex<Option<Instant>>,
    last_feedback_scan: Mutex<Option<Instant>>,
    last_specialist_reflect_global: Mutex<Option<Instant>>,
    last_companion_failure: Mutex<Option<Instant>>,
    companion_consecutive_failures: AtomicU32,
    started_at: Instant,
    /// Tracks L2 self-heal dispatch count & last wake timestamp per suspended `job_id`.
    ops_heal_state: Mutex<HashMap<String, (u32, Instant)>>,
    /// Suspended jobs already escalated to human via L2 AttentionBus notice (deduped).
    escalated_suspended_jobs: Mutex<HashSet<String>>,
    /// Recent Studio workflow event timestamps keyed by `(event_type, slug, studio_project_id)`.
    studio_event_dedup: Mutex<HashMap<(String, String, String), Instant>>,
    evolve_consecutive_failures: AtomicU32,
    directive_dispatcher: std::sync::RwLock<Option<DirectiveDispatcher>>,
    queued_directive_dispatcher: std::sync::RwLock<Option<DirectiveDispatcher>>,
    router_quota_probe: std::sync::RwLock<Option<RouterQuotaProbe>>,
    feedback_escalator: std::sync::RwLock<Option<FeedbackEscalator>>,
    proposal_notifier: std::sync::RwLock<Option<ProposalNotifier>>,
    feedback_group_poller: std::sync::RwLock<Option<FeedbackGroupPoller>>,
    project_group_notifier: std::sync::RwLock<Option<ProjectGroupNotifier>>,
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
        let proposals = ProposalStore::open(db.clone())?;
        let http_client = reqwest::Client::builder()
            .timeout(Duration::from_secs(15))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());

        Ok(Self {
            inner: Arc::new(AutonomyInner {
                db,
                jobs,
                fitness,
                proposals,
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
                proactive_patrol_enabled: AtomicBool::new(true),
                proactive_patrol_idle_mins: AtomicU64::new(15),
                proactive_patrol_daily_cap: AtomicU32::new(12),
                evolution_mode: AtomicU8::new(EvolutionMode::resolve_from_env().to_u8()),
                busy_agents: Mutex::new(HashSet::new()),
                busy_keys: Mutex::new(HashSet::new()),
                last_ops_wake: Mutex::new(None),
                last_strategy_wake: Mutex::new(None),
                last_evolve_wake: Mutex::new(None),
                last_slow_tick: Mutex::new(None),
                last_feedback_scan: Mutex::new(None),
                last_specialist_reflect_global: Mutex::new(None),
                last_companion_failure: Mutex::new(None),
                companion_consecutive_failures: AtomicU32::new(0),
                started_at: Instant::now(),
                ops_heal_state: Mutex::new(HashMap::new()),
                escalated_suspended_jobs: Mutex::new(HashSet::new()),
                studio_event_dedup: Mutex::new(HashMap::new()),
                evolve_consecutive_failures: AtomicU32::new(0),
                directive_dispatcher: std::sync::RwLock::new(None),
                queued_directive_dispatcher: std::sync::RwLock::new(None),
                router_quota_probe: std::sync::RwLock::new(None),
                feedback_escalator: std::sync::RwLock::new(None),
                proposal_notifier: std::sync::RwLock::new(None),
                feedback_group_poller: std::sync::RwLock::new(None),
                project_group_notifier: std::sync::RwLock::new(None),
            }),
        })
    }

    pub fn evolution_mode(&self) -> EvolutionMode {
        EvolutionMode::from_u8(self.inner.evolution_mode.load(Ordering::SeqCst))
    }

    pub fn set_evolution_mode(&self, mode: EvolutionMode) {
        self.inner
            .evolution_mode
            .store(mode.to_u8(), Ordering::SeqCst);
    }

    pub fn attach_feedback_group_poller(&self, poller: FeedbackGroupPoller) {
        if let Ok(mut guard) = self.inner.feedback_group_poller.write() {
            *guard = Some(poller);
        }
    }

    pub fn attach_project_group_notifier(&self, notifier: ProjectGroupNotifier) {
        if let Ok(mut guard) = self.inner.project_group_notifier.write() {
            *guard = Some(notifier);
        }
    }

    fn notify_project_group(&self, project_slug: &str, sender: &str, body: &str, payload: Value) {
        if project_slug.trim().is_empty() {
            return;
        }
        if let Some(cb) = self
            .inner
            .project_group_notifier
            .read()
            .ok()
            .and_then(|g| g.clone())
        {
            cb(
                project_slug.to_owned(),
                sender.to_owned(),
                body.to_owned(),
                payload,
            );
        }
    }

    pub fn proposals(&self) -> &ProposalStore {
        &self.inner.proposals
    }

    pub fn attach_proposal_notifier(&self, notifier: ProposalNotifier) {
        if let Ok(mut guard) = self.inner.proposal_notifier.write() {
            *guard = Some(notifier);
        }
    }

    /// Submit a construction/improvement proposal (resolving a real target agent)
    /// and notify front-brain `MainEventInbox` silently when new.
    pub fn submit_proposal(
        &self,
        mut input: SubmitProposalInput,
    ) -> Result<(EvolutionProposalRecord, bool), String> {
        if !self.evolution_mode().is_maintainer() {
            return Err(
                "client 模式仅通过整理个人记忆与经验达成进化，不创建平台源码建设提案；如遇平台缺陷请通过反馈群上报"
                    .to_owned(),
            );
        }
        let hint = format!(
            "{}\n{}\n{}",
            input.title,
            input.summary.as_deref().unwrap_or(""),
            input.action_plan.as_deref().unwrap_or("")
        );
        let resolved_agent = resolve_proposal_target_agent_with_hint(
            &self.inner.runtime,
            input.target_agent_id.as_deref(),
            input.work_dir.as_deref(),
            Some(&hint),
        );
        input.target_agent_id = Some(resolved_agent);
        let (rec, deduped) = self.inner.proposals.submit(input)?;
        if !deduped {
            if let Ok(guard) = self.inner.proposal_notifier.read() {
                if let Some(ref notify) = *guard {
                    notify(&rec);
                }
            }
        }
        Ok((rec, deduped))
    }

    /// Approve a proposal, ensuring its execution job targets a real existing agent.
    pub fn approve_proposal(
        &self,
        id: &str,
        note: Option<&str>,
    ) -> Result<(EvolutionProposalRecord, JobRecord), String> {
        let existing = self
            .inner
            .proposals
            .get(id)?
            .ok_or_else(|| format!("proposal not found: {id}"))?;
        let hint = format!(
            "{}\n{}\n{}",
            existing.title, existing.summary, existing.action_plan
        );
        let resolved_agent = resolve_proposal_target_agent_with_hint(
            &self.inner.runtime,
            Some(&existing.target_agent_id),
            Some(&existing.work_dir),
            Some(&hint),
        );
        self.inner
            .proposals
            .approve_with_agent(id, &self.inner.jobs, &resolved_agent, note)
    }

    /// Deterministic watermark settlement invoked by the kernel when a back-brain evolution
    /// patrol finishes (`Done`), eliminating any dependency on the LLM remembering to call
    /// `advance_watermarks`.
    pub fn settle_patrol_watermarks(&self, context: &Value) {
        let max_span = context
            .get("max_harvested_span_id")
            .and_then(Value::as_i64)
            .unwrap_or(0);
        let max_chat = context
            .get("max_harvested_chat_seq")
            .and_then(Value::as_i64)
            .unwrap_or(0);
        let golden_ids: Vec<String> = context
            .get("golden_job_ids")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(|v| v.as_str().map(ToOwned::to_owned))
                    .collect()
            })
            .unwrap_or_default();
        if max_span > 0 || max_chat > 0 || !golden_ids.is_empty() {
            let _ = evolution::advance_evolution_watermarks(
                &self.inner.db,
                &self.inner.jobs,
                max_span,
                max_chat,
                &golden_ids,
            );
        }
        self.inner
            .evolve_consecutive_failures
            .store(0, Ordering::Relaxed);
    }

    /// Applies exponential backoff when an `autonomy_evolution_patrol` directive fails or times
    /// out so the pump does not immediately re-dispatch a heavy patrol every 15s.
    pub fn note_patrol_failure(&self) {
        let streak = self
            .inner
            .evolve_consecutive_failures
            .fetch_add(1, Ordering::Relaxed)
            + 1;
        if let Ok(mut g) = self.inner.last_evolve_wake.lock() {
            *g = Some(Instant::now());
        }
        tracing::warn!(
            consecutive_failures = streak,
            "autonomy_evolution_patrol failed/timed out; backing off next automatic patrol"
        );
    }

    fn specialist_reflect_in_cooldown(&self, agent_id: &str) -> bool {
        let key = format!("specialist_reflect_cooldown:{agent_id}");
        let Ok(conn) = self.inner.db.lock() else {
            return true;
        };
        let ts = conn
            .query_row(
                "SELECT value FROM autonomy_watermarks WHERE key = ?1",
                rusqlite::params![key],
                |r| r.get::<_, String>(0),
            )
            .ok();
        let Some(ts_str) = ts else {
            return false;
        };
        chrono::DateTime::parse_from_rfc3339(&ts_str)
            .map(|dt| (Utc::now() - dt.with_timezone(&Utc)).num_seconds() < 7200)
            .unwrap_or(false)
    }

    fn mark_specialist_reflect_cooldown(&self, agent_id: &str) {
        let key = format!("specialist_reflect_cooldown:{agent_id}");
        let now = Utc::now().to_rfc3339();
        if let Ok(conn) = self.inner.db.lock() {
            let _ = conn.execute(
                "INSERT INTO autonomy_watermarks (key, value, updated_at)
                 VALUES (?1, ?2, ?2)
                 ON CONFLICT(key) DO UPDATE SET value = excluded.value, updated_at = excluded.updated_at",
                rusqlite::params![key, now],
            );
        }
    }

    pub fn sync_patrol_policy(&self, enabled: bool, idle_mins: u64, daily_cap: u32) {
        self.inner
            .proactive_patrol_enabled
            .store(enabled, Ordering::SeqCst);
        self.inner
            .proactive_patrol_idle_mins
            .store(idle_mins.clamp(5, 1_440), Ordering::SeqCst);
        self.inner
            .proactive_patrol_daily_cap
            .store(daily_cap.clamp(1, 12), Ordering::SeqCst);
    }

    pub fn proactive_patrol_enabled(&self) -> bool {
        self.inner.proactive_patrol_enabled.load(Ordering::SeqCst)
    }

    pub fn proactive_patrol_idle_mins(&self) -> u64 {
        self.inner.proactive_patrol_idle_mins.load(Ordering::SeqCst)
    }

    pub fn proactive_patrol_daily_cap(&self) -> u32 {
        self.inner.proactive_patrol_daily_cap.load(Ordering::SeqCst)
    }

    fn read_today_patrol_count(&self) -> u32 {
        let key = format!("proactive_patrol_count_{}", Utc::now().format("%Y-%m-%d"));
        let Ok(conn) = self.inner.db.lock() else {
            return 0;
        };
        conn.query_row(
            "SELECT value FROM autonomy_watermarks WHERE key = ?1",
            rusqlite::params![key],
            |r| r.get::<_, String>(0),
        )
        .ok()
        .and_then(|s| s.trim().parse::<u32>().ok())
        .unwrap_or(0)
    }

    fn read_last_patrol_at(&self) -> Option<String> {
        let Ok(conn) = self.inner.db.lock() else {
            return None;
        };
        conn.query_row(
            "SELECT value FROM autonomy_watermarks WHERE key = 'proactive_patrol_last_at'",
            [],
            |r| r.get::<_, String>(0),
        )
        .ok()
        .filter(|s| !s.trim().is_empty())
    }

    fn bump_today_patrol_count(&self, count_towards_quota: bool) {
        let now = Utc::now();
        let now_str = now.to_rfc3339();
        let Ok(conn) = self.inner.db.lock() else {
            return;
        };
        let _ = conn.execute(
            "INSERT INTO autonomy_watermarks (key, value, updated_at)
             VALUES ('proactive_patrol_last_at', ?1, ?1)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value, updated_at = excluded.updated_at",
            rusqlite::params![now_str],
        );
        if count_towards_quota {
            let key = format!("proactive_patrol_count_{}", now.format("%Y-%m-%d"));
            let prev: u32 = conn
                .query_row(
                    "SELECT value FROM autonomy_watermarks WHERE key = ?1",
                    rusqlite::params![key],
                    |r| r.get::<_, String>(0),
                )
                .ok()
                .and_then(|s| s.trim().parse::<u32>().ok())
                .unwrap_or(0);
            let next = (prev + 1).to_string();
            let _ = conn.execute(
                "INSERT INTO autonomy_watermarks (key, value, updated_at)
                 VALUES (?1, ?2, ?3)
                 ON CONFLICT(key) DO UPDATE SET value = excluded.value, updated_at = excluded.updated_at",
                rusqlite::params![key, next, now_str],
            );
        }
    }

    pub fn patrol_stats(&self) -> Value {
        json!({
            "evolution_mode": self.evolution_mode().as_str(),
            "enabled": self.proactive_patrol_enabled(),
            "idle_mins": self.proactive_patrol_idle_mins(),
            "daily_cap": self.proactive_patrol_daily_cap(),
            "today_count": self.read_today_patrol_count(),
            "last_patrol_at": self.read_last_patrol_at(),
        })
    }

    fn has_directive_dispatcher(&self) -> bool {
        self.inner
            .directive_dispatcher
            .read()
            .ok()
            .is_some_and(|g| g.is_some())
    }

    /// Dispatches a dynamic evolution / experience-summary / proposal patrol to `intelligence-hub/brain-ops`,
    /// where the native autonomy engine (`hub_evolve` + inspection tools) decides what to do.
    pub async fn trigger_backbrain_patrol(
        &self,
        trigger_reason: &str,
        force: bool,
    ) -> Result<Value, String> {
        let opportunities = evolution::scan_proactive_opportunities(
            &self.inner.db,
            &self.inner.jobs,
            &self.inner.fitness,
            &self.inner.proposals,
        )?;
        if !force && !opportunities.has_any_opportunity {
            // Advance scanned chat/span watermarks even when no high-leverage opportunity was
            // found so the background pump never spin-loops every cooldown tick on the same rows.
            self.settle_patrol_watermarks(&json!({
                "max_harvested_span_id": opportunities.base_digest.max_harvested_span_id,
                "max_harvested_chat_seq": opportunities.base_digest.max_harvested_chat_seq,
                "golden_job_ids": opportunities.base_digest.golden_job_ids,
            }));
            return Ok(json!({
                "ok": true,
                "dispatched": false,
                "reason": "no_opportunities",
                "trigger_reason": trigger_reason,
            }));
        }

        let summary_json = json!({
            "trigger_reason": trigger_reason,
            "golden_samples_count": opportunities.base_digest.golden_samples.len(),
            "repeated_failures_count": opportunities.base_digest.repeated_failures.len(),
            "chat_tool_frictions_count": opportunities.base_digest.chat_tool_frictions.len(),
            "user_corrections_count": opportunities.base_digest.user_corrections.len(),
            "cross_agent_systemic_count": opportunities.base_digest.cross_agent_systemic_frictions.len(),
            "slow_or_bloated_turns_count": opportunities.slow_or_bloated_turns.len(),
            "high_value_sessions_count": opportunities.high_value_completed_sessions.len(),
            "stale_active_genes_count": opportunities.stale_active_genes.len(),
            "degraded_skills_count": opportunities.degraded_skills.len(),
            "pending_proposals_count": opportunities.pending_proposals.len(),
            "recently_executed_proposals_count": opportunities.recently_executed_proposals.len(),
            "max_harvested_span_id": opportunities.base_digest.max_harvested_span_id,
            "max_harvested_chat_seq": opportunities.base_digest.max_harvested_chat_seq,
            "golden_job_ids": opportunities.base_digest.golden_job_ids,
        });

        let mode = self.evolution_mode();
        let goal = if mode.is_maintainer() {
            format!(
                r#"你是 Astmora 智能中枢的最高长官后脑 (`intelligence-hub / brain-ops`)，统管全局自进化、插件增益闭环、多智能体调度与内核演进（拥有 `hub_evolve`、`app_call(train-studio)`、`dispatch_work`、`hub_strategic_mind`、`hub_manage_autonomy`、`experience_*`、`memory_*`、`read`/`grep` 全部控制权）。
触发原因：`{trigger_reason}`。以下是本轮 0-Token 多维机会快照：

```json
{}
```

请你以**最高长官（Supreme Commander）**姿态自主统筹决策——遵循**反熵正向循环、数据实证优先、先查证再出击、宁精勿滥**，高效收口（常规 ≤ 10~12 轮工具调用，重大跨模块演进可派发异步 DGM 战役而非阻塞当前会话）：
1. **全局态势与灰度看门狗（优先）**：
   - 先调 `hub_evolve(action="scan_opportunities")` 获取完整态势；
   - 若存在劣化技能/钩子或需要巡检灰度插件，调用 `app_call(action="call", app_id="train-studio", method="dojo_check_plugin_canaries", params={{}})` 与 `dojo_harvest_live_regressions`：退化灰度立即自动回滚，稳定达标自动转正，并查看进行中的 DGM 战役（`dojo_list_kernel_goals`）。
2. **落地验收闭环与旧补丁清理**：若 `recently_executed_proposals` 非空，对照线上最新 `trace_spans` / `chat_tool_frictions` 核验原痛点是否彻底消除，调用 `hub_evolve(action="verify_proposal", ...)` 闭环；对已被代码/插件根治的过时临时 `guide_clause` / `memory_rule` 调 `hub_evolve(action="rollback_gene", ...)` 做减法。
3. **经验蒸馏与基因代谢**：对 `high_value_completed_sessions` / `golden_samples` 先查重合并，沉淀高复用通用 SOP；淘汰零命中或负命中的 `stale_active_genes`。
4. **全权指挥 L1/L2/L3/L4 四层自进化（无需等人催）**：
   - **L1/L2 即时软进化**：单智能体踩坑或主人纠偏（避开 `guide_cooldown_agents`），直接 `hub_evolve(action="apply_gene", action_kind="guide_clause"|"memory_rule"|"sop_card", ...)`。
   - **L3 技能与增益插件全自动闭环**：若 `degraded_skills` 非空，查证根因后可直接 `hub_evolve(action="apply_gene", action_kind="plugin_evolve", ...)`；若属于纯钩子增益插件或持续劣化（`recommended_escalation="dojo_start_kernel_goal"`）且当前无同类 DGM 战役在跑，**直接调用 `app_call(train-studio, dojo_start_kernel_goal, {{"plugin_target": "<pack_id>", "eval_model": "gpt-6.3-astra", "tournament": "adaptive", "tournament_b_model": "MiniMax-M4", "run_peer_agy": false, "run_tier_c": true, "auto_promote_plugin": true}})` 启动免编译盲测进化并自动灰度上线**！
   - **L4 内核架构进化**：发现跨 ≥ 2 个智能体的系统性内核缺陷或长期瓶颈，可查明源码后直接 `hub_evolve(action="submit_proposal", ...)`，或直接调用 `app_call(train-studio, dojo_start_kernel_goal, {{"goal_name": "...", "eval_model": "gpt-6.3-astra", "tournament": "adaptive", "tournament_b_model": "MiniMax-M4", "enable_tier2_architect": true, "run_peer_agy": false, "run_tier_c": true, "auto_submit_proposal": true}})` 在离线容器跑出盲测实证冠军！
5. **宪法红线（不可逾越）**：严禁 `git push`、严禁修改封存评测锁（`sealed_graders.sha256` / `arena_seal.sha256` / `harness_eval.rs` / `kernel_bench.rs` / `security.rs` / `sandbox.rs`）、严禁在巡检内调 `report_feedback` 给自己回派。
6. **清晰收尾**：完成统筹后调用 `directive_report(status="done", summary=...)` 输出精简战果（若无高杠杆动作则零浪费直接收口）。"#,
                serde_json::to_string_pretty(&summary_json).unwrap_or_else(|_| "{}".to_owned())
            )
        } else {
            format!(
                r#"你是 Astmora 智能中枢的后脑 (`brain-ops`)，正在执行**个人记忆与经验整理进化**（Client 模式，仅使用 `hub_evolve` + `experience_*` + `memory_*`）。
触发原因：`{trigger_reason}`。以下是本轮 0-Token 机会快照：

```json
{}
```

当前为**普通客户端模式**，严禁翻阅或修改 Astmora 源码、严禁调用 `submit_proposal`、严禁提交 `code_job` / `plugin_evolve` 或在本地建平台工单；请严格控制在 **≤ 5~6 轮工具调用**内专注做好个人记忆与经验整理：
1. **查看机会**：调用 `hub_evolve(action="scan_opportunities")` 了解近期高价值对话、用户明确纠偏、以及过时记忆基因；若无高杠杆整理价值，直接 `directive_report(status="done")` 收口。
2. **整理个人记忆与 SOP 经验**：对 `high_value_completed_sessions` / `golden_samples` / `user_corrections`，先 `experience_recall` / `memory_recall` 查重合并，通过 `hub_evolve(action="apply_gene", action_kind="memory_rule"|"sop_card"|"guide_clause", ...)` 沉淀用户习惯、长期偏好与可复用工作流 SOP（不含临时文件名或一次性日期）。
3. **淘汰过时记忆**：对 `stale_active_genes`（长期零命中或负命中）确认已失效后调用 `hub_evolve(action="rollback_gene", gene_id=...)` 精简。
4. **遇到平台自身 Bug**：不要在本地改源码或建平台工单；若确认为可复现的平台工具缺陷，可调用 `report_feedback`（系统会在用户开启反馈群开关时自动脱敏上报至官方反馈群）。
5. **快速收尾**：完成后立即调用 `directive_report(status="done", summary=...)` 输出简洁事实结论。"#,
                serde_json::to_string_pretty(&summary_json).unwrap_or_else(|_| "{}".to_owned())
            )
        };

        let is_auto_idle = trigger_reason == "idle_proactive_patrol";
        if let Some(bus_res) = self.dispatch_via_bus(crate::hub_control::CreateDirectiveInput {
            agent_id: Some(HUB_AGENT_ID.to_owned()),
            target_brain: BRAIN_OPS_SESSION_ID.to_owned(),
            title: format!("后脑动态进化与巡检（{trigger_reason}）"),
            goal: goal.clone(),
            context: Some(summary_json.clone()),
            priority: Some(if force { 55 } else { 35 }),
            source: Some("autonomy_evolution_patrol".to_owned()),
        }) {
            return match bus_res {
                Ok(Some(rec)) => {
                    self.bump_today_patrol_count(is_auto_idle);
                    Ok(json!({
                        "ok": true,
                        "dispatched": true,
                        "mode": "directive_bus",
                        "directive_id": rec.id,
                        "trigger_reason": trigger_reason,
                        "summary": summary_json,
                    }))
                }
                Ok(None) => Ok(json!({
                    "ok": true,
                    "dispatched": false,
                    "reason": "brain_ops_busy",
                    "trigger_reason": trigger_reason,
                })),
                Err(err) => Err(err),
            };
        }

        // Standalone fallback when no DirectiveBus is attached.
        let reply = self
            .run_hub_mind_turn(
                BRAIN_OPS_SESSION_ID,
                &format!("Back-Brain Evolution Patrol: {trigger_reason}"),
                goal,
                Duration::from_secs(180),
            )
            .await?;
        self.settle_patrol_watermarks(&summary_json);
        self.bump_today_patrol_count(is_auto_idle);
        Ok(json!({
            "ok": true,
            "dispatched": true,
            "mode": "direct_brain_ops",
            "trigger_reason": trigger_reason,
            "reply": reply,
        }))
    }

    pub fn attach_directive_dispatcher(&self, dispatcher: DirectiveDispatcher) {
        if let Ok(mut guard) = self.inner.directive_dispatcher.write() {
            *guard = Some(dispatcher);
        }
    }

    /// Attaches a non-dropping queued dispatcher used for explicit software-delivery stage
    /// handoffs (`astmora-studio` events) so handoffs are queued cleanly even when the target
    /// agent (`intelligence-hub` / QA / Lead) is momentarily busy with another turn.
    pub fn attach_queued_directive_dispatcher(&self, dispatcher: DirectiveDispatcher) {
        if let Ok(mut guard) = self.inner.queued_directive_dispatcher.write() {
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
        let _ = self
            .inner
            .proposals
            .mark_failed_by_job(&job.id, &format!("cancelled: {reason}"));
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

    fn dispatch_via_queued_bus(
        &self,
        input: crate::hub_control::CreateDirectiveInput,
    ) -> Option<Result<Option<crate::hub_control::HubDirectiveRecord>, String>> {
        let cb = self
            .inner
            .queued_directive_dispatcher
            .read()
            .ok()
            .and_then(|g| g.clone())
            .or_else(|| {
                self.inner
                    .directive_dispatcher
                    .read()
                    .ok()
                    .and_then(|g| g.clone())
            })?;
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
            self.evolution_mode(),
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
            let past_startup_grace = self.inner.started_at.elapsed() >= STARTUP_EVOLUTION_GRACE;
            let hub_brain_ops_busy = self
                .inner
                .runtime
                .is_session_active(HUB_AGENT_ID, BRAIN_OPS_SESSION_ID);
            let check_chat_signals = past_startup_grace
                && self.allow_self_evolution()
                && sensor.energy == EnergyState::Green
                && sensor.queues.golden_unharvested == 0
                && !(self.has_directive_dispatcher() && hub_brain_ops_busy);
            let can_global_specialist_reflect = self
                .inner
                .last_specialist_reflect_global
                .lock()
                .ok()
                .map(|g| {
                    g.map(|t| t.elapsed() >= SPECIALIST_REFLECT_GLOBAL_SPACING)
                        .unwrap_or(true)
                })
                .unwrap_or(false);
            let check_specialist_reflect = past_startup_grace
                && self.allow_self_evolution()
                && sensor.energy == EnergyState::Green
                && self.has_directive_dispatcher()
                && can_global_specialist_reflect
                && self.inner.runtime.active_turn_count() == 0;
            let companion_in_backoff = {
                let failures = self
                    .inner
                    .companion_consecutive_failures
                    .load(Ordering::Relaxed);
                let backoff_secs = companion_failure_backoff_secs(failures);
                backoff_secs > 0
                    && self
                        .inner
                        .last_companion_failure
                        .lock()
                        .ok()
                        .and_then(|g| *g)
                        .is_some_and(|at| at.elapsed() < Duration::from_secs(backoff_secs))
            };
            let check_companion = sensor.energy == EnergyState::Green
                && !companion_in_backoff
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
                specialist_reflect_candidates,
                specialist_reflect_max_seen,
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
                let moment = if check_companion
                    && !companion::main_session_has_pending_user_tail(&k_slow.inner.db)
                {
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
                let (spec_candidates, spec_max_seen) = if check_specialist_reflect {
                    evolution::find_specialist_reflection_candidates(&k_slow.inner.db)
                } else {
                    (Vec::new(), 0)
                };
                (
                    unblocked,
                    orphans,
                    rolled_back,
                    chat_sig,
                    moment,
                    fb_candidates,
                    spec_candidates,
                    spec_max_seen,
                )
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
                if self.evolution_mode().is_maintainer() {
                    if let Some(poller) = self
                        .inner
                        .feedback_group_poller
                        .read()
                        .ok()
                        .and_then(|g| g.clone())
                    {
                        poller();
                    }
                }
                if !rolled_back.is_empty() {
                    tracing::warn!(
                        rolled_back = ?rolled_back,
                        "autonomy v3 auto-rolled back regressed GUIDE.md gene(s)"
                    );
                }
                // 4b. Dynamic Back-Brain Evolution & Proactive Idle Patrol:
                // - When reactive signals exist (`golden_unharvested` or chat friction/corrections),
                //   dispatch dynamic evolution to `brain-ops` (native autonomy engine + real
                //   inspection tools) when DirectiveBus is attached, or fall back to
                //   the fast 2-step cycle in standalone mode.
                // - When the system is idle (`GREEN`, empty immediate queue, owner idle >= N mins,
                //   under daily patrol cap), proactively wake `brain-ops` to audit slow turns,
                //   summarize high-value sessions, clean stale genes, and submit proposals.
                let has_job_golden = sensor.queues.golden_unharvested > 0;
                if past_startup_grace
                    && self.allow_self_evolution()
                    && sensor.energy == EnergyState::Green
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

                    if (has_job_golden || has_chat_signals)
                        && can_evolve
                        && !self.inner.evolution_in_flight.load(Ordering::SeqCst)
                        && !(self.has_directive_dispatcher() && hub_brain_ops_busy)
                    {
                        if let Ok(mut g) = self.inner.last_evolve_wake.lock() {
                            *g = Some(Instant::now());
                        }
                        let trigger = if has_job_golden {
                            "golden_sample_harvest"
                        } else {
                            "chat_friction_harvest"
                        };
                        let k = self.clone();
                        if self.has_directive_dispatcher() {
                            tokio::spawn(async move {
                                match k.trigger_backbrain_patrol(trigger, false).await {
                                    Ok(res) => {
                                        let dispatched = res
                                            .get("dispatched")
                                            .and_then(serde_json::Value::as_bool)
                                            .unwrap_or(false);
                                        let reason = res
                                            .get("reason")
                                            .and_then(serde_json::Value::as_str)
                                            .unwrap_or("");
                                        if dispatched {
                                            k.inner
                                                .evolve_consecutive_failures
                                                .store(0, Ordering::Relaxed);
                                            tracing::info!(
                                                trigger,
                                                dispatched = true,
                                                "autonomy v3 dispatched dynamic evolution to back-brain"
                                            );
                                        } else {
                                            let streak = k
                                                .inner
                                                .evolve_consecutive_failures
                                                .fetch_add(1, Ordering::Relaxed)
                                                + 1;
                                            tracing::debug!(
                                                trigger,
                                                dispatched = false,
                                                reason,
                                                backoff_streak = streak,
                                                "autonomy v3 dynamic evolution patrol skipped (backing off)"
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
                                            "autonomy v3 back-brain evolution dispatch failed (backing off)"
                                        );
                                    }
                                }
                            });
                        } else {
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
                    } else if self.proactive_patrol_enabled()
                        && can_evolve
                        && sensor.queues.immediate_queued == 0
                        && sensor.queues.running == 0
                        && sensor.queues.verifying == 0
                        && !self.inner.evolution_in_flight.load(Ordering::SeqCst)
                        && !self
                            .inner
                            .runtime
                            .is_session_active(HUB_AGENT_ID, BRAIN_OPS_SESSION_ID)
                        && self.read_today_patrol_count() < self.proactive_patrol_daily_cap()
                    {
                        let idle_threshold_secs =
                            (self.proactive_patrol_idle_mins().max(5) * 60) as i64;
                        let k = self.clone();
                        tokio::spawn(async move {
                            let should_patrol = tokio::task::spawn_blocking({
                                let k2 = k.clone();
                                move || {
                                    let now_utc = Utc::now();
                                    let tz = companion::resolve_owner_tz_offset_for_workspace(
                                        &k2.inner.workspace_root,
                                    );
                                    let activity = companion::collect_owner_activity_with_tz(
                                        &k2.inner.db,
                                        now_utc,
                                        tz,
                                    );
                                    let owner_idle_ok = activity
                                        .last_user_msg_at
                                        .map(|ts| (now_utc - ts).num_seconds() >= idle_threshold_secs)
                                        .unwrap_or(false);
                                    if !owner_idle_ok {
                                        return false;
                                    }
                                    if let Some(last_at) = k2.read_last_patrol_at() {
                                        if let Ok(parsed) = chrono::DateTime::parse_from_rfc3339(&last_at) {
                                            if (now_utc - parsed.with_timezone(&Utc)).num_seconds() < 3600 {
                                                return false;
                                            }
                                        }
                                    }
                                    evolution::scan_proactive_opportunities(
                                        &k2.inner.db,
                                        &k2.inner.jobs,
                                        &k2.inner.fitness,
                                        &k2.inner.proposals,
                                    )
                                    .map(|d| d.has_any_opportunity)
                                    .unwrap_or(false)
                                }
                            })
                            .await
                            .unwrap_or(false);

                            if should_patrol {
                                if let Ok(mut g) = k.inner.last_evolve_wake.lock() {
                                    *g = Some(Instant::now());
                                }
                                match k.trigger_backbrain_patrol("idle_proactive_patrol", false).await {
                                    Ok(res) => tracing::info!(
                                        dispatched = res
                                            .get("dispatched")
                                            .and_then(serde_json::Value::as_bool)
                                            .unwrap_or(false),
                                        "autonomy v3 idle proactive back-brain patrol triggered"
                                    ),
                                    Err(err) => tracing::warn!(
                                        error = %err,
                                        "autonomy v3 idle proactive back-brain patrol failed"
                                    ),
                                }
                            }
                        });
                    }
                }

                // 4b-local. Dual-level evolution (staggered 1-at-a-time): wake at most ONE
                // specialist's OWN `brain-ops` per global 120s idle window to distill
                // codebase-specific experience locally without causing upstream LLM bursts.
                if check_specialist_reflect {
                    let mut dispatched_any = false;
                    let mut advanced_span_id: i64 = 0;
                    for (span_id, spec_agent_id, spec_session_id, tool_calls, tool_errors) in
                        specialist_reflect_candidates
                    {
                        let Ok(agent) = self.inner.runtime.agents().get(&spec_agent_id) else {
                            advanced_span_id = advanced_span_id.max(span_id);
                            continue;
                        };
                        if agent.is_hub
                            || self
                                .inner
                                .runtime
                                .is_session_active(&spec_agent_id, BRAIN_OPS_SESSION_ID)
                            || self.specialist_reflect_in_cooldown(&spec_agent_id)
                        {
                            advanced_span_id = advanced_span_id.max(span_id);
                            continue;
                        }
                        let project_scope_hint = agent
                            .owned_projects
                            .first()
                            .map(|p| format!("（本项目请显式传 `scope=\"domain:{p}\"`，项目级测试库/环境/端口事实不要写到 `agent:{spec_agent_id}`）"))
                            .unwrap_or_default();
                        let goal = format!(
                            "你是「{}」(`{}`) 的专属后脑 (`brain-ops`)。\n\
                             刚刚在会话 `{}` 中完成了一轮高复杂度交互（工具调用 {} 次，其中报错 {} 次）。\n\
                             请按 `knowledge-curator` 三层知识规范静默开展局部复盘（不打扰主人，控制在 4~6 轮内快速收口）：\n\
                             1. 先检索既有经验（`memory_recall` / `experience_recall`）并按需查看本次改动/上下文；\n\
                             2. 三层严格分流（严禁写入明文密码/Token/AKSK，严禁把具体日期/时间戳、单次新闻案例或临时 cluster ID 写进长期记忆）：\n\
                                - 稳定环境/部署/架构事实（主机、端口、启动命令、多端拓扑）→ 覆盖更新 `projects/<slug>/.astmora/docs/`（如 `deploy.md`/`env.md`，自动进 `.git/info/exclude` 不脏仓）；\n\
                                - 可复用踩坑症状 + 根因 + 避坑做法 → `experience_write`（自动落 `projects/<slug>/.astmora/experiences/`）；\n\
                                - 一句话长期硬约束/偏好/禁忌 → `memory_write`{}（自动落 `projects/<slug>/.astmora/memory.md`）；\n\
                             3. 若发现底层平台工具/运行时通用缺陷，调用 `report_feedback` 上报中枢；\n\
                             4. 若无高复用价值内容，无需强行写入，直接调用 `directive_report(status=\"done\", summary=\"局部复盘完成，无需新增经验\")` 静默收口。",
                            agent.name, spec_agent_id, spec_session_id, tool_calls, tool_errors, project_scope_hint
                        );
                        if let Some(Ok(Some(rec))) =
                            self.dispatch_via_bus(crate::hub_control::CreateDirectiveInput {
                                agent_id: Some(spec_agent_id.clone()),
                                target_brain: BRAIN_OPS_SESSION_ID.to_owned(),
                                title: format!("专家局部复盘（{}）", agent.name),
                                goal,
                                context: Some(json!({
                                    "session_id": spec_session_id,
                                    "tool_calls": tool_calls,
                                    "tool_errors": tool_errors,
                                })),
                                priority: Some(25),
                                source: Some("specialist_local_reflect".to_owned()),
                            })
                        {
                            self.mark_specialist_reflect_cooldown(&spec_agent_id);
                            if let Ok(mut g) = self.inner.last_specialist_reflect_global.lock() {
                                *g = Some(Instant::now());
                            }
                            advanced_span_id = advanced_span_id.max(span_id);
                            dispatched_any = true;
                            tracing::info!(
                                agent_id = %spec_agent_id,
                                directive_id = %rec.id,
                                tool_calls,
                                tool_errors,
                                "dispatched staggered silent specialist_local_reflect directive"
                            );
                            // Strictly 1 specialist per global window to avoid LLM router bursts.
                            break;
                        }
                    }
                    if dispatched_any {
                        evolution::advance_specialist_reflect_watermark(
                            &self.inner.db,
                            advanced_span_id,
                        );
                    } else if specialist_reflect_max_seen > 0 {
                        evolution::advance_specialist_reflect_watermark(
                            &self.inner.db,
                            specialist_reflect_max_seen,
                        );
                    }
                }

                // 4d. Shaniu Companion Life-Rhythm Check (0-Token presence/tact evaluator)
                if let Some(moment) = companion_moment {
                    let k = self.clone();
                    tokio::spawn(async move {
                        match k.trigger_companion_outreach(moment, None).await {
                            Ok(res) => {
                                k.inner
                                    .companion_consecutive_failures
                                    .store(0, Ordering::Relaxed);
                                if let Ok(mut g) = k.inner.last_companion_failure.lock() {
                                    *g = None;
                                }
                                tracing::info!(
                                    moment = %res.moment,
                                    seq = res.assistant_seq,
                                    "shaniu companion proactive outreach delivered to hub main"
                                );
                            }
                            Err(err) => {
                                let failures = k
                                    .inner
                                    .companion_consecutive_failures
                                    .fetch_add(1, Ordering::Relaxed)
                                    .saturating_add(1);
                                if let Ok(mut g) = k.inner.last_companion_failure.lock() {
                                    *g = Some(Instant::now());
                                }
                                let backoff_secs = companion_failure_backoff_secs(failures);
                                tracing::warn!(
                                    error = %err,
                                    consecutive_failures = failures,
                                    backoff_secs,
                                    "shaniu companion outreach failed; backing off"
                                );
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

        // Dirty-repo guard ONLY for low-priority autonomous background tasks from hub strategy/evolution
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
            parent_session_id: Some(BRAIN_OPS_SESSION_ID.to_owned()),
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
                            // Close approved proposal lifecycle & auto-retire superseded L1 patch gene.
                            if let Ok(Some(exec_prop)) = self
                                .inner
                                .proposals
                                .mark_executed_by_job(&done_job.id, &done_job.result_summary)
                            {
                                tracing::info!(
                                    proposal_id = %exec_prop.id,
                                    job_id = %done_job.id,
                                    "approved evolution proposal transitioned to executed"
                                );
                                if let Some(ref old_gene_id) = exec_prop.supersedes_gene_id {
                                    match self.inner.fitness.rollback_gene(
                                        old_gene_id,
                                        &self.inner.runtime,
                                        &self.inner.experiences,
                                    ) {
                                        Ok(_) => tracing::info!(
                                            proposal_id = %exec_prop.id,
                                            retired_gene_id = %old_gene_id,
                                            "auto-retired temporary L1 gene superseded by executed proposal"
                                        ),
                                        Err(err) => tracing::warn!(
                                            proposal_id = %exec_prop.id,
                                            retired_gene_id = %old_gene_id,
                                            error = %err,
                                            "failed to auto-retire superseded gene"
                                        ),
                                    }
                                }
                            }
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
                            let _ = self
                                .inner
                                .proposals
                                .mark_failed_by_job(&susp_job.id, &susp_job.last_error);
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

        // Ephemeral autonomy job sessions are one-shot attempts; always reclaim the hot session
        // file after completion/failure/timeout so finished retries never pile up as dead active
        // child windows in the UI (full transcripts remain permanently archived in `chat_history`).
        let _ = self
            .inner
            .runtime
            .sessions()
            .close_and_remove(&job.agent_id, &session_id)
            .await;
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
                    let _ = self
                        .inner
                        .proposals
                        .mark_failed_by_job(&susp_job.id, &susp_job.last_error);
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

    /// Dispatch: wakes `brain-ops` (or the bound project-team agent for `astmora-studio`
    /// software-delivery lifecycle events) for external plugin events.
    pub async fn dispatch_tactical_event(
        &self,
        plugin_id: &str,
        event_type: &str,
        payload: &Value,
    ) -> Result<String, String> {
        if plugin_id.eq_ignore_ascii_case("astmora-studio") {
            return self.dispatch_studio_delivery_event(event_type, payload).await;
        }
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

    /// Deterministic software-delivery event router for `astmora-studio`:
    /// routes PRD snapshots, stale change notifications, QA reviews, dev handoffs, bugs (with
    /// >=3 bounce escalation), and QA pass notices directly to the physically isolated project
    /// team (`proj-<slug>`, `proj-<slug>-qa`, `proj-<slug>-ui`) or Hub.
    async fn dispatch_studio_delivery_event(
        &self,
        event_type: &str,
        payload: &Value,
    ) -> Result<String, String> {
        let raw_slug = payload
            .get("project_slug")
            .or_else(|| payload.get("astmora_project_id"))
            .or_else(|| payload.get("astmoraProjectId"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();
        let slug = raw_slug
            .strip_prefix("projects/")
            .unwrap_or(raw_slug)
            .strip_prefix("proj-")
            .unwrap_or(raw_slug.strip_prefix("projects/").unwrap_or(raw_slug))
            .to_ascii_lowercase();
        let studio_pid = payload
            .get("studio_project_id")
            .or_else(|| payload.get("projectId"))
            .or_else(|| payload.get("project_id"))
            .and_then(Value::as_str)
            .unwrap_or("");
        if let Ok(mut dedup) = self.inner.studio_event_dedup.lock() {
            let now = Instant::now();
            dedup.retain(|_, ts| now.saturating_duration_since(*ts) < STUDIO_EVENT_DEDUP_WINDOW);
            let key = (
                event_type.to_owned(),
                slug.clone(),
                studio_pid.to_owned(),
            );
            if dedup.contains_key(&key) {
                return Ok(format!(
                    "deduplicated studio event `{event_type}` for `{}` within {}s window",
                    if slug.is_empty() { studio_pid } else { &slug },
                    STUDIO_EVENT_DEDUP_WINDOW.as_secs()
                ));
            }
            dedup.insert(key, now);
        }
        let bounce_count = payload
            .get("bounce_count")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let lead_id = (!slug.is_empty()).then(|| format!("proj-{slug}"));
        let qa_id = (!slug.is_empty()).then(|| format!("proj-{slug}-qa"));
        let ui_id = (!slug.is_empty()).then(|| format!("proj-{slug}-ui"));
        let agent_exists = |id: &Option<String>| {
            id.as_deref()
                .and_then(|aid| self.inner.runtime.agents().get(aid).ok())
                .is_some_and(|a| !a.is_archived())
        };

        let pm_hint = payload
            .get("pm_agent_id")
            .or_else(|| payload.get("pmAgentId"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();
        let pm_arg = if pm_hint.is_empty() {
            "pm_agent_id=\"pm-software|pm-ecommerce|pm-business-ops（按所属领域匹配，可自动拉入项目群）\"".to_owned()
        } else {
            format!("pm_agent_id=\"{pm_hint}\"")
        };

        let (target_agent, title, instruction) = match event_type {
            "project.initiated" | "prd.snapshot_frozen" => {
                if agent_exists(&qa_id) {
                    (
                        qa_id.clone().unwrap(),
                        format!("立项用例拆解：{slug}"),
                        format!(
                            "项目管理 Studio（`{studio_pid}`）已冻结 PRD 基线快照，请立即执行测试左移（所有 Studio 操作统一通过 `astmora app call astmora-studio <method> --params '{{...}}'` 执行）：\n\
                             1. 调用 `astmora app call astmora-studio studio_list_prd_blocks` 与 `studio_get_project` 精读需求；\n\
                             2. 列出模糊点或边界疑问与需求方/产品对齐；\n\
                             3. 使用 `astmora app call astmora-studio studio_generate_test_cases_from_prd` 与 `studio_upsert_test_case` 完善覆盖正常流/异常流/边界条件的测试用例，提交需求方评审。"
                        ),
                    )
                } else {
                    (
                        HUB_AGENT_ID.to_owned(),
                        format!("立项建项目组：{}", if slug.is_empty() { studio_pid } else { &slug }),
                        format!(
                            "项目管理 Studio（`{studio_pid}`）已冻结立项 PRD，但尚未发现对应活跃项目组。\n\
                             请调用 `agent_foundry(action=\"provision_project_team\", project_slug=..., project_name=..., studio_project_id=\"{studio_pid}\", has_ui=..., {pm_arg})` 创建专属项目组与项目协同群；\n\
                             建组后并行派发：① QA 按 AC 拆解完整测试用例；② 有 UI 时先调用 `astmora app call astmora-studio studio_list_stale_items` 并将**全部**标脏画布（`staleScreens` 全量清单，不可遗漏）一并交由项目 UI 刷新消脏。"
                        ),
                    )
                }
            }
            "prd.changed_stale" => {
                let target = if agent_exists(&qa_id) {
                    qa_id.clone().unwrap()
                } else {
                    HUB_AGENT_ID.to_owned()
                };
                (
                    target,
                    format!("需求变更同步更新用例：{slug}"),
                    format!(
                        "Studio 项目 `{studio_pid}` 上游 PRD 发生变更并已将下游标为 `stale`。\n\
                         1. 调用 `astmora app call astmora-studio studio_list_stale_items` 与 `studio_list_prd_blocks` 核对变更点；\n\
                         2. 增量更新受影响的测试用例（如有 UI 屏幕标脏，同时提醒 `{}` 刷新活原型），并提交需求方确认变更用例。",
                        ui_id.as_deref().unwrap_or("项目 UI")
                    ),
                )
            }
            "review.approved" => {
                let target = if agent_exists(&lead_id) {
                    lead_id.clone().unwrap()
                } else {
                    HUB_AGENT_ID.to_owned()
                };
                (
                    target,
                    format!("评审通过开始研发：{slug}"),
                    format!(
                        "Studio 项目 `{studio_pid}` 的测试用例与原型已通过需求方评审！\n\
                         1. 调用 `astmora app call astmora-studio studio_export_handoff_markdown` 与 `studio_list_test_cases` 拉取完整研发契约；\n\
                         2. 按需拆分子窗口（`fork_session` + `git worktree`）并行编码并跑通全部自测；\n\
                         3. 自测全绿后更新 Studio WorkItem 状态，并调用 `astmora app call astmora-studio studio_trigger_workflow_event` 触发 `dev.ready_for_qa` 交由 `{}` 独立黑盒验证。",
                        qa_id.as_deref().unwrap_or("项目 QA")
                    ),
                )
            }
            "dev.ready_for_qa" => {
                let target = if agent_exists(&qa_id) {
                    qa_id.clone().unwrap()
                } else {
                    HUB_AGENT_ID.to_owned()
                };
                (
                    target,
                    format!("提测独立黑盒验收：{slug}"),
                    format!(
                        "项目负责人已自测通过并提测（Studio 项目 `{studio_pid}`）。\n\
                         1. 严守 `read_only` 红线（禁止改业务源码），**禁止用 `bash`/`pty` 试跑测试命令**（会被只读策略拒）；\n\
                         2. 第一步直接调用 `sandbox_verify(command=\"...\", repo_dir=...)` 在零污染一次性隔离副本中独立运行全量测试、自定义边界探针或浏览器 E2E，拿到可复查退出码、`repo_head`、`source_repo_untouched=true` 与实跑输出（无需委派开发代跑）；\n\
                         3. 调用 `astmora app call astmora-studio studio_create_test_run` 创建独立验收轮次，对照 `studio_list_test_cases` 写入带实跑证据的 `studio_record_test_result`；\n\
                         4. 发现缺陷调用 `astmora app call astmora-studio studio_upsert_bug` 建 Bug 单打回 `{}`；全部通过则调用 `studio_trigger_workflow_event` 触发 `qa.passed` 请需求方终验。",
                        lead_id.as_deref().unwrap_or("项目负责人")
                    ),
                )
            }
            "bug.created" | "bug.reopened" => {
                if bounce_count >= 3 {
                    (
                        HUB_AGENT_ID.to_owned(),
                        format!("Bug 连续打回 ≥3 次升级人工介入：{slug}"),
                        format!(
                            "Studio 项目 `{studio_pid}` 有 Bug 连续打回 {bounce_count} 次未收口，触发熔断机制。请汇总复现路径与历史修法，提请主人拍板决策，避免开发与 QA 死循环空耗。"
                        ),
                    )
                } else {
                    let target = if agent_exists(&lead_id) {
                        lead_id.clone().unwrap()
                    } else {
                        HUB_AGENT_ID.to_owned()
                    };
                    (
                        target,
                        format!("修复缺陷单：{slug}"),
                        format!(
                            "Studio 项目 `{studio_pid}` 收到新/重开缺陷单，请立即调用 `astmora app call astmora-studio studio_list_bugs` 读取复现步骤，在隔离分支修复并补充回归单测，自测通过后更新 Bug 状态为 `resolved` 并触发 `dev.ready_for_qa` 请 `{}` 复测。",
                            qa_id.as_deref().unwrap_or("项目 QA")
                        ),
                    )
                }
            }
            "qa.passed" => (
                HUB_AGENT_ID.to_owned(),
                format!("QA 验证通过，请需求方终验：{slug}"),
                format!(
                    "Studio 项目 `{studio_pid}` 已通过专职 QA 独立实测验收！请调用 `astmora app call astmora-studio studio_get_project` 与 `studio_list_test_cases` 汇总通过率、实测证据与预览入口，向主人发出正式业务验收请求。"
                ),
            ),
            _ => (
                HUB_AGENT_ID.to_owned(),
                format!("Studio 协作事件：astmora-studio/{event_type}"),
                format!(
                    "项目管理 Studio 推送了事件 `{event_type}`，请结合项目 `{studio_pid}` 当前状态路由给对应角色推进。"
                ),
            ),
        };

        let full_goal = format!(
            "{instruction}\n\n### 事件上下文（Studio SSOT）\n```json\n{}\n```\n完成后请调用 `directive_report(status=\"done\", summary=...)` 回传结果。",
            serde_json::to_string_pretty(payload).unwrap_or_else(|_| "{}".to_owned())
        );

        if !slug.is_empty() {
            let stage_badge = match event_type {
                "project.initiated" | "prd.snapshot_frozen" => "📐 立项与需求基线冻结",
                "prd.changed_stale" => "⚠️ 需求变更（下游已标脏 stale）",
                "review.approved" => "✅ 用例与原型评审通过，进入研发",
                "dev.ready_for_qa" => "🧪 研发自测通过，已提测",
                "bug.created" | "bug.reopened" => {
                    if bounce_count >= 3 {
                        "🚨 Bug 连续打回 ≥3 次（熔断升级人工拍板）"
                    } else {
                        "🐛 新建/重开缺陷单"
                    }
                }
                "qa.passed" => "🎉 QA 黑盒实测全绿，等待需求方终验",
                _ => "📣 项目管理 Studio 协作事件",
            };
            let group_body = format!(
                "**{stage_badge}**\n\
                 - 阶段任务：{title}\n\
                 - 自动派发给：`@{target_agent}`\n\
                 - Studio 项目：`{}`\n\n\
                 > {instruction}",
                if studio_pid.is_empty() {
                    "-"
                } else {
                    studio_pid
                }
            );
            self.notify_project_group(
                &slug,
                "项目管理 Studio",
                &group_body,
                json!({
                    "kind": "studio_delivery_event",
                    "event_type": event_type,
                    "project_slug": slug,
                    "studio_project_id": studio_pid,
                    "target_agent": target_agent,
                    "bounce_count": bounce_count,
                }),
            );
        }

        if let Some(bus_res) = self.dispatch_via_queued_bus(crate::hub_control::CreateDirectiveInput {
            agent_id: Some(target_agent.clone()),
            target_brain: BRAIN_OPS_SESSION_ID.to_owned(),
            title: title.clone(),
            goal: full_goal.clone(),
            context: Some(json!({
                "plugin_id": "astmora-studio",
                "event_type": event_type,
                "project_slug": slug,
                "studio_project_id": studio_pid,
            })),
            priority: Some(72),
            source: Some("studio_delivery_workflow".to_owned()),
        }) {
            return match bus_res {
                Ok(Some(rec)) => Ok(format!(
                    "routed studio event `{event_type}` -> `{target_agent}` (directive `{}`)",
                    rec.id
                )),
                Ok(None) => Ok(format!(
                    "queued/busy: `{target_agent}` already active for `{event_type}`"
                )),
                Err(err) => Err(err),
            };
        }

        // Fallback when no DirectiveBus is attached
        self.run_hub_mind_turn(
            BRAIN_OPS_SESSION_ID,
            &title,
            full_goal,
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
        let _ = focus_title;
        let brain_model_override = std::env::var("ASTMORA_EVOLUTION_MODEL")
            .ok()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty());
        let req = TurnRequest {
            agent_id: HUB_AGENT_ID.to_owned(),
            session_id: brain_sid.to_owned(),
            message: prompt,
            images: Vec::new(),
            model_override: brain_model_override,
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

    #[test]
    fn companion_failure_backoff_scales_exponentially_and_caps() {
        assert_eq!(companion_failure_backoff_secs(0), 0);
        assert_eq!(companion_failure_backoff_secs(1), 300);
        assert_eq!(companion_failure_backoff_secs(2), 600);
        assert_eq!(companion_failure_backoff_secs(3), 1200);
        assert_eq!(companion_failure_backoff_secs(4), 2400);
        assert_eq!(companion_failure_backoff_secs(5), 3600);
        assert_eq!(companion_failure_backoff_secs(12), 3600);
    }
}
