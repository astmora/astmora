use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, Mutex},
    time::Duration,
};

use chrono::{DateTime, Utc};
use serde_json::{json, Value};
use tokio::sync::mpsc;
use uuid::Uuid;

use crate::{
    domain::{
        format_local_time, is_hub_mind_session_id, parse_run_at, AgentConfig, CreateScheduleRequest,
        DelayUnit, DomainError, HotSession, NewHistoryEntry, Schedule, ScheduleDelay,
        ScheduleTarget, SessionEngine, SessionEntry, SessionKind, SessionStatus, TriggerMode,
        MAIN_SESSION_ID,
    },
    llm::MessageRole,
};

use super::{engine::Runtime, events::RuntimeEvent, tools::ToolExecutionOutput};

const DEFAULT_TICK_SECS: u64 = 5;
const DEFAULT_PROBE_INTERVAL_SECS: u64 = 60;
const DEFAULT_PULSE_INTERVAL_SECS: u64 = 1_800;
const DEFAULT_MAINTENANCE_INTERVAL_SECS: u64 = 300;
const DEFAULT_DISTILL_CHECK_INTERVAL_SECS: u64 = 60;
const DEFAULT_SLEEP_CONSOLIDATION_INTERVAL_SECS: u64 = 12 * 3_600;

/// Configuration for the host-managed background scheduler loop driving:
/// 1. Explicit/autonomous `schedules` (all agents regardless of `TriggerMode`);
/// 2. 0-Token `TriggerMode::ConditionProbe` periodic checks;
/// 3. Periodic `TriggerMode::ProactivePulse` wake-ups;
/// 4. Long-running endurance hygiene, idle memory distillation, and sleep-time consolidation/reflection.
#[derive(Clone, Copy, Debug)]
pub struct SchedulerConfig {
    pub tick_interval: Duration,
    pub probe_interval: Duration,
    pub pulse_interval: Duration,
    pub maintenance_interval: Duration,
    pub distill_check_interval: Duration,
    pub sleep_consolidation_interval: Duration,
}

impl Default for SchedulerConfig {
    fn default() -> Self {
        Self {
            tick_interval: Duration::from_secs(DEFAULT_TICK_SECS),
            probe_interval: Duration::from_secs(DEFAULT_PROBE_INTERVAL_SECS),
            pulse_interval: Duration::from_secs(DEFAULT_PULSE_INTERVAL_SECS),
            maintenance_interval: Duration::from_secs(DEFAULT_MAINTENANCE_INTERVAL_SECS),
            distill_check_interval: Duration::from_secs(DEFAULT_DISTILL_CHECK_INTERVAL_SECS),
            sleep_consolidation_interval: Duration::from_secs(
                DEFAULT_SLEEP_CONSOLIDATION_INTERVAL_SECS,
            ),
        }
    }
}

impl SchedulerConfig {
    pub fn from_env() -> Self {
        let tick_secs = std::env::var("ASTMORA_NEXT_SCHEDULER_TICK_SECS")
            .ok()
            .and_then(|v| v.parse::<u64>().ok())
            .map(|s| s.clamp(1, 60))
            .unwrap_or(DEFAULT_TICK_SECS);
        let probe_secs = std::env::var("ASTMORA_NEXT_PROBE_INTERVAL_SECS")
            .ok()
            .and_then(|v| v.parse::<u64>().ok())
            .map(|s| s.clamp(5, 3_600))
            .unwrap_or(DEFAULT_PROBE_INTERVAL_SECS);
        let pulse_secs = std::env::var("ASTMORA_NEXT_PULSE_INTERVAL_SECS")
            .ok()
            .and_then(|v| v.parse::<u64>().ok())
            .map(|s| s.clamp(30, 86_400))
            .unwrap_or(DEFAULT_PULSE_INTERVAL_SECS);
        let maintenance_secs = std::env::var("ASTMORA_NEXT_MAINTENANCE_INTERVAL_SECS")
            .ok()
            .and_then(|v| v.parse::<u64>().ok())
            .map(|s| s.clamp(15, 86_400))
            .unwrap_or(DEFAULT_MAINTENANCE_INTERVAL_SECS);
        let distill_check_secs = std::env::var("ASTMORA_MEMORY_DISTILL_CHECK_SECS")
            .ok()
            .and_then(|v| v.parse::<u64>().ok())
            .map(|s| s.clamp(10, 3_600))
            .unwrap_or(DEFAULT_DISTILL_CHECK_INTERVAL_SECS);
        let sleep_consolidate_secs = std::env::var("ASTMORA_MEMORY_CONSOLIDATE_SECS")
            .ok()
            .and_then(|v| v.parse::<u64>().ok())
            .map(|s| s.clamp(300, 7 * 86_400))
            .unwrap_or(DEFAULT_SLEEP_CONSOLIDATION_INTERVAL_SECS);

        Self {
            tick_interval: Duration::from_secs(tick_secs),
            probe_interval: Duration::from_secs(probe_secs),
            pulse_interval: Duration::from_secs(pulse_secs),
            maintenance_interval: Duration::from_secs(maintenance_secs),
            distill_check_interval: Duration::from_secs(distill_check_secs),
            sleep_consolidation_interval: Duration::from_secs(sleep_consolidate_secs),
        }
    }
}

#[derive(Debug)]
struct SchedulerInner {
    started_at: DateTime<Utc>,
    last_probe_at: HashMap<String, DateTime<Utc>>,
    last_pulse_at: HashMap<String, DateTime<Utc>>,
    active_pulses: HashSet<String>,
    last_maintenance_at: DateTime<Utc>,
    last_distill_check_at: DateTime<Utc>,
    last_sleep_consolidation_at: DateTime<Utc>,
}

impl Default for SchedulerInner {
    fn default() -> Self {
        let now = Utc::now();
        Self {
            started_at: now,
            last_probe_at: HashMap::new(),
            last_pulse_at: HashMap::new(),
            active_pulses: HashSet::new(),
            last_maintenance_at: now,
            last_distill_check_at: now,
            last_sleep_consolidation_at: now,
        }
    }
}

/// Thread-safe cadence tracker for `ConditionProbe` and `ProactivePulse` agents.
#[derive(Clone, Default)]
pub(super) struct SchedulerState {
    inner: Arc<Mutex<SchedulerInner>>,
}

impl SchedulerState {
    fn probe_due(&self, agent_id: &str, now: DateTime<Utc>, interval: Duration) -> bool {
        let mut guard = self.inner.lock().expect("scheduler state poisoned");
        let last = guard
            .last_probe_at
            .get(agent_id)
            .copied()
            .unwrap_or(guard.started_at);
        let elapsed = (now - last).num_milliseconds();
        if elapsed >= interval.as_millis() as i64 {
            guard.last_probe_at.insert(agent_id.to_owned(), now);
            true
        } else {
            false
        }
    }

    fn try_claim_pulse(&self, agent_id: &str, now: DateTime<Utc>, interval: Duration) -> bool {
        let mut guard = self.inner.lock().expect("scheduler state poisoned");
        if guard.active_pulses.contains(agent_id) {
            return false;
        }
        let last = guard
            .last_pulse_at
            .get(agent_id)
            .copied()
            .unwrap_or(guard.started_at);
        let elapsed = (now - last).num_milliseconds();
        if elapsed < interval.as_millis() as i64 {
            return false;
        }
        guard.last_pulse_at.insert(agent_id.to_owned(), now);
        guard.active_pulses.insert(agent_id.to_owned());
        true
    }

    fn release_pulse(&self, agent_id: &str) {
        let mut guard = self.inner.lock().expect("scheduler state poisoned");
        guard.active_pulses.remove(agent_id);
    }

    fn maintenance_due(&self, now: DateTime<Utc>, interval: Duration) -> bool {
        let mut guard = self.inner.lock().expect("scheduler state poisoned");
        let elapsed = (now - guard.last_maintenance_at).num_milliseconds();
        if elapsed >= interval.as_millis() as i64 {
            guard.last_maintenance_at = now;
            true
        } else {
            false
        }
    }

    fn distill_check_due(&self, now: DateTime<Utc>, interval: Duration) -> bool {
        let mut guard = self.inner.lock().expect("scheduler state poisoned");
        let elapsed = (now - guard.last_distill_check_at).num_milliseconds();
        if elapsed >= interval.as_millis() as i64 {
            guard.last_distill_check_at = now;
            true
        } else {
            false
        }
    }

    fn sleep_consolidation_due(&self, now: DateTime<Utc>, interval: Duration) -> bool {
        let mut guard = self.inner.lock().expect("scheduler state poisoned");
        let elapsed = (now - guard.last_sleep_consolidation_at).num_milliseconds();
        if elapsed >= interval.as_millis() as i64 {
            guard.last_sleep_consolidation_at = now;
            true
        } else {
            false
        }
    }

    pub(super) fn prune_missing_agents(&self, live_agents: &HashSet<String>) -> usize {
        let mut guard = self.inner.lock().expect("scheduler state poisoned");
        let before = guard.last_probe_at.len() + guard.last_pulse_at.len();
        guard.last_probe_at.retain(|id, _| live_agents.contains(id));
        guard.last_pulse_at.retain(|id, _| live_agents.contains(id));
        before.saturating_sub(guard.last_probe_at.len() + guard.last_pulse_at.len())
    }
}

impl Runtime {
    /// Spawn the host background scheduler loop driving due schedules, 0-Token condition probes,
    /// periodic proactive pulses, endurance hygiene maintenance, and idle memory distillation.
    pub fn spawn_scheduler(&self, config: SchedulerConfig) -> tokio::task::JoinHandle<()> {
        let runtime = self.clone();
        tokio::spawn(async move {
            let mut ticker = tokio::time::interval(config.tick_interval);
            ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            loop {
                ticker.tick().await;
                if runtime.is_draining() || !runtime.is_scheduler_active() {
                    continue;
                }
                let now = Utc::now();
                if let Err(err) = runtime.deliver_due_schedules_at(now).await {
                    tracing::warn!(%err, "scheduler failed to deliver due schedules");
                }
                if let Err(err) = runtime
                    .run_condition_probes_at(now, config.probe_interval)
                    .await
                {
                    tracing::warn!(%err, "scheduler failed running condition probes");
                }
                if let Err(err) = runtime
                    .run_proactive_pulses_at(now, config.pulse_interval)
                    .await
                {
                    tracing::warn!(%err, "scheduler failed running proactive pulses");
                }
                if runtime
                    .scheduler_state
                    .maintenance_due(now, config.maintenance_interval)
                {
                    if let Err(err) = runtime.run_endurance_maintenance().await {
                        tracing::warn!(%err, "scheduler failed endurance maintenance");
                    }
                }
                if runtime
                    .scheduler_state
                    .distill_check_due(now, config.distill_check_interval)
                {
                    if let Err(err) = runtime.run_idle_memory_distillation_sweep(now).await {
                        tracing::warn!(%err, "scheduler failed idle memory distillation sweep");
                    }
                }
                if runtime.memory_distill_config().enabled
                    && !runtime.has_active_turns()
                    && runtime
                        .scheduler_state
                        .sleep_consolidation_due(now, config.sleep_consolidation_interval)
                {
                    match runtime.run_sleep_time_consolidation(true).await {
                        Ok(rep)
                            if rep.auto_merged > 0
                                || rep.llm_merged > 0
                                || rep.llm_superseded > 0
                                || rep.reflections_created > 0 =>
                        {
                            tracing::info!(
                                auto_merged = rep.auto_merged,
                                llm_merged = rep.llm_merged,
                                llm_superseded = rep.llm_superseded,
                                reflections = rep.reflections_created,
                                fragments_folded = rep.fragments_folded,
                                "scheduled sleep-time memory consolidation & reflection completed"
                            );
                        }
                        Ok(_) => {}
                        Err(err) => {
                            tracing::warn!(%err, "scheduled sleep-time memory consolidation failed");
                        }
                    }
                }
            }
        })
    }

    /// Create a persistent schedule and emit a `ScheduleCreated` event on the bus.
    pub fn create_schedule(
        &self,
        req: CreateScheduleRequest,
        events: Option<&mpsc::UnboundedSender<RuntimeEvent>>,
    ) -> Result<Schedule, DomainError> {
        let _ = self.agents.get(&req.agent_id)?;
        let sched = self.schedules.create(req)?;
        let _ = self.archive.record_event(
            &sched.agent_id,
            sched.target.as_str(),
            "schedule_created",
            &json!({
                "schedule_id": sched.id,
                "target": sched.target.as_str(),
                "kind": sched.kind.as_str(),
                "next_fire_at": sched.next_fire_at.to_rfc3339(),
                "created_by": sched.created_by,
                "content": sched.content,
            }),
        );
        self.publish_event(
            &sched.agent_id,
            &events.cloned(),
            RuntimeEvent::ScheduleCreated {
                schedule_id: sched.id.clone(),
                target: sched.target.as_str().to_owned(),
                kind: sched.kind.as_str().to_owned(),
                next_fire_at: sched.next_fire_at.to_rfc3339(),
                content: sched.content.clone(),
            },
        );
        Ok(sched)
    }

    /// Cancel a schedule and emit a `ScheduleCancelled` event on the bus.
    pub fn cancel_schedule(
        &self,
        id: &str,
        owner_agent_id: Option<&str>,
        events: Option<&mpsc::UnboundedSender<RuntimeEvent>>,
    ) -> Result<Schedule, DomainError> {
        let sched = self.schedules.cancel(id, owner_agent_id)?;
        let _ = self.archive.record_event(
            &sched.agent_id,
            sched.target.as_str(),
            "schedule_cancelled",
            &json!({ "schedule_id": sched.id }),
        );
        self.publish_event(
            &sched.agent_id,
            &events.cloned(),
            RuntimeEvent::ScheduleCancelled {
                schedule_id: sched.id.clone(),
            },
        );
        Ok(sched)
    }

    /// Claim and asynchronously dispatch every schedule due at or before `now`.
    pub async fn deliver_due_schedules_at(
        &self,
        now: DateTime<Utc>,
    ) -> Result<Vec<Schedule>, DomainError> {
        let due = self.schedules.claim_due(now)?;
        for sched in &due {
            let runtime = self.clone();
            let sched_owned = sched.clone();
            tokio::spawn(async move {
                runtime.execute_fired_schedule(sched_owned, now).await;
            });
        }
        Ok(due)
    }

    pub async fn deliver_due_schedules(&self) -> Result<Vec<Schedule>, DomainError> {
        self.deliver_due_schedules_at(Utc::now()).await
    }

    /// Tier 2 (`TriggerMode::ConditionProbe`): run 0-Token deterministic condition checks and
    /// dispatch work only when a condition actually hits (zero LLM tokens when healthy).
    pub async fn run_condition_probes_at(
        &self,
        now: DateTime<Utc>,
        probe_interval: Duration,
    ) -> Result<usize, DomainError> {
        let agents = self.agents.list()?;
        let mut triggered = 0usize;
        for agent in agents {
            if agent.trigger != TriggerMode::ConditionProbe {
                continue;
            }
            if !self
                .scheduler_state
                .probe_due(&agent.id, now, probe_interval)
            {
                continue;
            }
            if agent.is_hub {
                let tasks = self
                    .patrol_and_schedule_compacts("condition_probe", None)
                    .await?;
                if !tasks.is_empty() {
                    triggered += tasks.len();
                    self.publish_event(
                        &agent.id,
                        &None,
                        RuntimeEvent::TriggerFired {
                            trigger: "condition_probe".into(),
                            session_id: MAIN_SESSION_ID.into(),
                            reason: format!("patrol scheduled {} compact task(s)", tasks.len()),
                        },
                    );
                }
            } else {
                let reports = self.inspect_sessions(Some(&agent.id)).await?;
                for rep in reports {
                    if rep.session_id == MAIN_SESSION_ID
                        && rep.needs_compact
                        && !rep.has_inflight_compact
                    {
                        if let Ok((task, created)) = self
                            .schedule_compact_task(
                                &agent.id,
                                MAIN_SESSION_ID,
                                "condition_probe",
                                None,
                                Some("condition_probe detected soft watermark exceeded"),
                                None,
                            )
                            .await
                        {
                            if created {
                                triggered += 1;
                                self.publish_event(
                                    &agent.id,
                                    &None,
                                    RuntimeEvent::TriggerFired {
                                        trigger: "condition_probe".into(),
                                        session_id: MAIN_SESSION_ID.into(),
                                        reason: format!(
                                            "scheduled compact task {} ({:.0}%)",
                                            task.id,
                                            rep.usage_ratio * 100.0
                                        ),
                                    },
                                );
                            }
                        }
                    }
                }
            }
        }
        Ok(triggered)
    }

    /// Tier 3 (`TriggerMode::ProactivePulse`): wake agents explicitly opted into periodic pulse
    /// cadence inside an isolated `Background` session, skipping while foreground `main` is busy.
    pub async fn run_proactive_pulses_at(
        &self,
        now: DateTime<Utc>,
        pulse_interval: Duration,
    ) -> Result<usize, DomainError> {
        let agents = self.agents.list()?;
        let mut fired = 0usize;
        for agent in agents {
            if agent.trigger != TriggerMode::ProactivePulse {
                continue;
            }
            if self.is_session_active(&agent.id, MAIN_SESSION_ID) {
                continue;
            }
            if !self
                .scheduler_state
                .try_claim_pulse(&agent.id, now, pulse_interval)
            {
                continue;
            }
            fired += 1;
            let runtime = self.clone();
            let agent_owned = agent.clone();
            tokio::spawn(async move {
                runtime.execute_proactive_pulse(agent_owned, now).await;
                runtime.scheduler_state.release_pulse(&agent.id);
            });
        }
        Ok(fired)
    }

    async fn execute_fired_schedule(&self, sched: Schedule, fired_at: DateTime<Utc>) {
        let agent = match self.agents.get(&sched.agent_id) {
            Ok(a) => a,
            Err(err) => {
                let _ = self
                    .schedules
                    .record_outcome(&sched.id, Some(&err.to_string()));
                tracing::warn!(%err, schedule_id = %sched.id, agent_id = %sched.agent_id, "scheduled agent missing");
                return;
            }
        };

        let wake_prompt = format_schedule_wake_message(&sched, fired_at);

        match sched.target {
            ScheduleTarget::Main => {
                self.deliver_schedule_to_main(agent, sched, wake_prompt)
                    .await;
            }
            ScheduleTarget::Background => {
                self.deliver_schedule_to_background(agent, sched, wake_prompt)
                    .await;
            }
        }
    }

    async fn deliver_schedule_to_main(
        &self,
        agent: AgentConfig,
        sched: Schedule,
        wake_prompt: String,
    ) {
        let turn_lock = self.session_turn_lock(&agent.id, MAIN_SESSION_ID);
        let _turn_guard = turn_lock.lock().await;

        let Some((turn_id, mut cancel_rx)) =
            self.try_register_callback_cancel(&agent.id, MAIN_SESSION_ID)
        else {
            // A user turn is already queued on `main`: fold this scheduled wake directly into hot
            // history so the waiting user turn sees it without fighting for the lock.
            match self
                .inject_system_wake_entry(&agent.id, MAIN_SESSION_ID, &wake_prompt)
                .await
            {
                Ok(()) => {
                    let _ = self.schedules.record_outcome(&sched.id, None);
                    self.record_and_publish_schedule_fired(&sched, MAIN_SESSION_ID, false);
                }
                Err(err) => {
                    let _ = self
                        .schedules
                        .record_outcome(&sched.id, Some(&err.to_string()));
                    tracing::warn!(%err, schedule_id = %sched.id, "failed injecting queued schedule wake");
                }
            }
            drop(_turn_guard);
            return;
        };

        let session = match self.sessions.load_or_create_main(&agent.id).await {
            Ok(s) => s,
            Err(err) => {
                let _ = self
                    .schedules
                    .record_outcome(&sched.id, Some(&err.to_string()));
                self.clear_cancel(&agent.id, MAIN_SESSION_ID, turn_id);
                drop(_turn_guard);
                return;
            }
        };

        self.record_and_publish_schedule_fired(&sched, MAIN_SESSION_ID, true);

        let (effective_engine, effective_model_override) = self
            .resolve_effective_turn_engine(&agent, &session, None)
            .await;
        let outcome = match effective_engine {
            crate::domain::SessionEngine::Acp { agent_id: acp_id } => {
                Box::pin(self.run_acp_session_turn(
                    &agent,
                    session,
                    &acp_id,
                    &wake_prompt,
                    Vec::new(),
                    None,
                    effective_model_override,
                    None,
                    &mut cancel_rx,
                ))
                .await
            }
            crate::domain::SessionEngine::Api => {
                self.run_session_loop(
                    &agent,
                    session,
                    &wake_prompt,
                    Vec::new(),
                    effective_model_override,
                    None,
                    &mut cancel_rx,
                    0,
                    super::engine::CollabTrace::default(),
                )
                .await
            }
        };

        self.clear_cancel(&agent.id, MAIN_SESSION_ID, turn_id);
        drop(_turn_guard);

        match outcome {
            Ok(_) => {
                let _ = self.schedules.record_outcome(&sched.id, None);
                let _ = self
                    .maybe_trigger_host_compact(&agent.id, MAIN_SESSION_ID, None)
                    .await;
            }
            Err(err) => {
                if *cancel_rx.borrow() {
                    // The `[Scheduled Wake]` entry was already appended to `sessions/main.json`
                    // before cancellation, so the preempting user turn inherits it cleanly.
                    let _ = self.schedules.record_outcome(&sched.id, None);
                } else {
                    let _ = self
                        .schedules
                        .record_outcome(&sched.id, Some(&err.to_string()));
                    tracing::warn!(%err, schedule_id = %sched.id, agent_id = %agent.id, "scheduled main turn failed");
                    self.publish_event(
                        &agent.id,
                        &None,
                        RuntimeEvent::Error {
                            session_id: MAIN_SESSION_ID.into(),
                            message: err.to_string(),
                        },
                    );
                }
            }
        }
    }

    async fn deliver_schedule_to_background(
        &self,
        agent: AgentConfig,
        sched: Schedule,
        wake_prompt: String,
    ) {
        let sid = format!("bg-{}", &Uuid::new_v4().simple().to_string()[..8]);
        let now = Utc::now();
        let bg_session = HotSession {
            id: sid.clone(),
            agent_id: agent.id.clone(),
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
            goal: Some(sched.content.clone()),
            cwd: None,
            capability: sched.capability.clone(),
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
        if let Err(err) = self.sessions.create(&bg_session).await {
            let _ = self
                .schedules
                .record_outcome(&sched.id, Some(&err.to_string()));
            return;
        }

        let (turn_id, mut cancel_rx) = self.register_cancel(&agent.id, &sid);
        let focus_title: String = sched
            .content
            .lines()
            .next()
            .unwrap_or(&sched.content)
            .chars()
            .take(64)
            .collect();
        let _ = self.set_window_focus(
            &agent.id,
            &sid,
            if focus_title.trim().is_empty() {
                "Background scheduled task"
            } else {
                focus_title.trim()
            },
            Some(&sched.content),
            None,
            None,
            None,
        );
        self.record_and_publish_schedule_fired(&sched, &sid, true);

        let outcome = self
            .run_session_loop(
                &agent,
                bg_session,
                &wake_prompt,
                Vec::new(),
                None,
                None,
                &mut cancel_rx,
                0,
                super::engine::CollabTrace::default(),
            )
            .await;

        self.clear_cancel(&agent.id, &sid, turn_id);
        let _ = self.clear_window_attention(&agent.id, &sid, None);
        let _ = self.sessions.close_and_remove(&agent.id, &sid).await;
        self.cleanup_closed_session_state(&agent.id, &sid);

        match outcome {
            Ok(_) => {
                let _ = self.schedules.record_outcome(&sched.id, None);
            }
            Err(err) => {
                let _ = self
                    .schedules
                    .record_outcome(&sched.id, Some(&err.to_string()));
                if !*cancel_rx.borrow() {
                    tracing::warn!(%err, schedule_id = %sched.id, session_id = %sid, "scheduled background turn failed");
                    self.publish_event(
                        &agent.id,
                        &None,
                        RuntimeEvent::Error {
                            session_id: sid,
                            message: err.to_string(),
                        },
                    );
                }
            }
        }
    }

    async fn execute_proactive_pulse(&self, agent: AgentConfig, fired_at: DateTime<Utc>) {
        let sid = format!("bg-{}", &Uuid::new_v4().simple().to_string()[..8]);
        let bg_session = HotSession {
            id: sid.clone(),
            agent_id: agent.id.clone(),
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
            goal: Some("Proactive periodic pulse check".to_owned()),
            cwd: None,
            capability: None,
            background: true,
            keep_open: false,
            status: SessionStatus::Active,
            summary: None,
            watermark_seq: 0,
            activated_tool_groups: Vec::new(),
            entries: Vec::new(),
            created_at: fired_at,
            updated_at: fired_at,
        };
        if let Err(err) = self.sessions.create(&bg_session).await {
            tracing::warn!(%err, agent_id = %agent.id, "failed creating proactive pulse session");
            return;
        }

        let (turn_id, mut cancel_rx) = self.register_cancel(&agent.id, &sid);
        let _ = self.set_window_focus(
            &agent.id,
            &sid,
            "Proactive periodic pulse check",
            None,
            None,
            None,
            None,
        );
        let reason = format!("periodic pulse at {}", format_local_time(fired_at));
        let _ = self.archive.record_event(
            &agent.id,
            &sid,
            "trigger_fired",
            &json!({
                "trigger": "proactive_pulse",
                "reason": reason,
            }),
        );
        self.publish_event(
            &agent.id,
            &None,
            RuntimeEvent::TriggerFired {
                trigger: "proactive_pulse".into(),
                session_id: sid.clone(),
                reason,
            },
        );

        let pulse_prompt = format!(
            "[Proactive Pulse · {}]\n\
             这是一次周期性主动脉冲唤醒。请结合你的热记忆、待办与当前职责快速评估：\n\
             1. 若此刻有值得跟进、检查或提醒的事项，直接执行或给出精炼结论；\n\
             2. 若需要延后到具体时间点跟进，可调用 `schedule` 预约精确唤醒；\n\
             3. 若当前无需打扰，简短记明原因后结束本轮即可。",
            format_local_time(fired_at)
        );

        let outcome = self
            .run_session_loop(
                &agent,
                bg_session,
                &pulse_prompt,
                Vec::new(),
                None,
                None,
                &mut cancel_rx,
                0,
                super::engine::CollabTrace::default(),
            )
            .await;

        self.clear_cancel(&agent.id, &sid, turn_id);
        let _ = self.clear_window_attention(&agent.id, &sid, None);
        let _ = self.sessions.close_and_remove(&agent.id, &sid).await;
        self.cleanup_closed_session_state(&agent.id, &sid);

        if let Err(err) = outcome {
            if !*cancel_rx.borrow() {
                tracing::warn!(%err, agent_id = %agent.id, session_id = %sid, "proactive pulse turn failed");
                self.publish_event(
                    &agent.id,
                    &None,
                    RuntimeEvent::Error {
                        session_id: sid,
                        message: err.to_string(),
                    },
                );
            }
        }
    }

    pub(super) async fn inject_system_wake_entry(
        &self,
        agent_id: &str,
        session_id: &str,
        content: &str,
    ) -> Result<(), DomainError> {
        let session = if session_id == MAIN_SESSION_ID {
            self.sessions.load_or_create_main(agent_id).await?
        } else if is_hub_mind_session_id(session_id) {
            self.sessions
                .load_or_create_hub_mind(agent_id, session_id)
                .await?
        } else {
            self.sessions.get(agent_id, session_id).await?
        };
        let now = Utc::now();
        let seq = self.archive.append(&NewHistoryEntry {
            agent_id,
            session_id: &session.id,
            session_kind: session.kind,
            role: MessageRole::User,
            content,
            thinking: None,
            tool_calls: &[],
            tool_call_id: None,
            tool_name: None,
            tool_path: None,
            created_at: now,
        })?;
        self.sessions
            .append_out_of_band_entries(
                agent_id,
                &session.id,
                vec![SessionEntry {
                    seq,
                    role: MessageRole::User,
                    content: content.to_owned(),
                    thinking: None,
                    images: Vec::new(),
                    tool_calls: Vec::new(),
                    tool_call_id: None,
                    tool_name: None,
                    tool_path: None,
                    tool_paths: Vec::new(),
                    responses_output: Vec::new(),
                    created_at: now,
                }],
            )
            .await?;
        Ok(())
    }

    fn record_and_publish_schedule_fired(
        &self,
        sched: &Schedule,
        session_id: &str,
        triggered_turn: bool,
    ) {
        let _ = self.archive.record_event(
            &sched.agent_id,
            session_id,
            "schedule_fired",
            &json!({
                "schedule_id": sched.id,
                "target": sched.target.as_str(),
                "kind": sched.kind.as_str(),
                "fire_count": sched.fire_count,
                "triggered_turn": triggered_turn,
                "content": sched.content,
            }),
        );
        self.publish_event(
            &sched.agent_id,
            &None,
            RuntimeEvent::ScheduleFired {
                schedule_id: sched.id.clone(),
                session_id: session_id.to_owned(),
                target: sched.target.as_str().to_owned(),
                kind: sched.kind.as_str().to_owned(),
                content: sched.content.clone(),
                triggered_turn,
            },
        );
    }

    /// Execute the model-facing `schedule` tool (`add` / `list` / `cancel`).
    pub(super) fn exec_schedule(
        &self,
        agent: &AgentConfig,
        args: &Value,
        events: Option<&mpsc::UnboundedSender<RuntimeEvent>>,
    ) -> ToolExecutionOutput {
        let action = args
            .get("action")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase();

        match action.as_str() {
            "add" | "create" => {
                let content = args
                    .get("content")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim()
                    .to_owned();
                let target_raw = args.get("target").and_then(Value::as_str).unwrap_or("main");
                let target = match ScheduleTarget::parse(target_raw) {
                    Ok(t) => t,
                    Err(err) => return ToolExecutionOutput::err(err.to_string()),
                };

                let delay = match args.get("delay") {
                    Some(v) if !v.is_null() => {
                        let amount = match v.get("amount").and_then(Value::as_u64) {
                            Some(n) => n,
                            None => {
                                return ToolExecutionOutput::err(
                                    "delay.amount must be a positive integer",
                                )
                            }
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

                match self.create_schedule(
                    CreateScheduleRequest {
                        agent_id: agent.id.clone(),
                        target,
                        content,
                        capability,
                        delay,
                        run_at,
                        cron,
                        created_by: "agent".into(),
                    },
                    events,
                ) {
                    Ok(sched) => ToolExecutionOutput::ok_json(json!({
                        "ok": true,
                        "now_local": format_local_time(Utc::now()),
                        "next_fire_at_local": format_local_time(sched.next_fire_at),
                        "schedule": sched,
                    })),
                    Err(err) => ToolExecutionOutput::err(err.to_string()),
                }
            }
            "list" => {
                let include_inactive = args
                    .get("include_inactive")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                match self.schedules.list(Some(&agent.id), include_inactive, 50) {
                    Ok(items) => ToolExecutionOutput::ok_json(json!({
                        "ok": true,
                        "now_local": format_local_time(Utc::now()),
                        "schedules": items,
                    })),
                    Err(err) => ToolExecutionOutput::err(err.to_string()),
                }
            }
            "cancel" | "remove" | "delete" => {
                let Some(id) = args
                    .get("id")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                else {
                    return ToolExecutionOutput::err("missing required parameter: id");
                };
                let owner_guard = if agent.is_hub {
                    None
                } else {
                    Some(agent.id.as_str())
                };
                match self.cancel_schedule(id, owner_guard, events) {
                    Ok(sched) => ToolExecutionOutput::ok_json(json!({
                        "ok": true,
                        "schedule": sched,
                    })),
                    Err(err) => ToolExecutionOutput::err(err.to_string()),
                }
            }
            other => ToolExecutionOutput::err(format!(
                "invalid schedule action '{other}' (expected 'add', 'list', or 'cancel')"
            )),
        }
    }
}

fn format_schedule_wake_message(sched: &Schedule, fired_at: DateTime<Utc>) -> String {
    let kind_label = match sched.kind {
        crate::domain::ScheduleKind::Once => "一次性定时唤醒",
        crate::domain::ScheduleKind::Cron => "周期定时唤醒",
    };
    format!(
        "[Scheduled Wake · {} · {} · id={}]\n{}",
        kind_label,
        format_local_time(fired_at),
        sched.id,
        sched.content.trim()
    )
}
