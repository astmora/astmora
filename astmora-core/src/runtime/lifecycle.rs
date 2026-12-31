use std::{
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Arc, Mutex,
    },
};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::domain::{atomic_write_json, DomainError, BRAIN_OPS_SESSION_ID, HUB_AGENT_ID};

use super::{engine::Runtime, events::RuntimeEvent};

static PROCESS_PANIC_COUNT: AtomicU64 = AtomicU64::new(0);

/// Increment the process-wide panic counter (invoked from the panic hook in `main.rs`)
/// so the Blue-Green gateway watchdog can immediately spot panics during cutover.
pub fn record_process_panic() {
    PROCESS_PANIC_COUNT.fetch_add(1, Ordering::Relaxed);
}

pub fn process_panic_count() -> u64 {
    PROCESS_PANIC_COUNT.load(Ordering::Relaxed)
}

/// Optional pending background task carried across a Blue-Green soul takeover.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingTaskCarryover {
    pub agent_id: String,
    pub session_id: String,
    pub goal: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capability: Option<String>,
}

/// Persistent Soul Handoff Snapshot stored at `.data/hub/soul_snapshot.json`.
/// Written before cutover (or rollback) and consumed by the newly activated slot for fast recovery.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SoulSnapshot {
    pub id: String,
    pub intent: String,
    #[serde(default)]
    pub verification_summary: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resume_prompt: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from_release_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to_release_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from_slot: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to_slot: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub backup_dir: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pending_tasks: Vec<PendingTaskCarryover>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rollback_reason: Option<String>,
    /// `"pending"` | `"recovered"` | `"rolled_back"`
    pub status: String,
    pub created_at: DateTime<Utc>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recovered_at: Option<DateTime<Utc>>,
}

pub fn soul_snapshot_path(data_dir: &Path) -> PathBuf {
    data_dir.join("hub").join("soul_snapshot.json")
}

pub fn write_soul_snapshot(
    data_dir: &Path,
    snapshot: &SoulSnapshot,
) -> Result<PathBuf, DomainError> {
    let path = soul_snapshot_path(data_dir);
    atomic_write_json(&path, snapshot)?;
    Ok(path)
}

pub fn read_soul_snapshot(data_dir: &Path) -> Result<Option<SoulSnapshot>, DomainError> {
    let path = soul_snapshot_path(data_dir);
    if !path.is_file() {
        return Ok(None);
    }
    let raw = std::fs::read_to_string(&path)?;
    let parsed: SoulSnapshot = serde_json::from_str(&raw)?;
    Ok(Some(parsed))
}

/// Live runtime lifecycle telemetry exposed via `GET /api/runtime/status`.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RuntimeStatus {
    pub pid: u32,
    pub slot: String,
    pub version: String,
    pub git_sha: String,
    pub build_unix: String,
    pub started_at: DateTime<Utc>,
    pub shadow_mode: bool,
    pub standby: bool,
    pub draining: bool,
    pub active_turns: usize,
    pub active_forks: usize,
    #[serde(default)]
    pub active_background_jobs: usize,
    pub inflight_compacts: usize,
    pub idle_for_upgrade: bool,
    pub panic_count: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recovered_snapshot_id: Option<String>,
}

#[derive(Clone)]
pub(super) struct RuntimeLifecycle {
    pub slot: String,
    pub shadow_mode: bool,
    pub started_at: DateTime<Utc>,
    pub draining: Arc<AtomicBool>,
    pub scheduler_active: Arc<AtomicBool>,
    pub scheduler_disabled_by_host: Arc<AtomicBool>,
    pub recovered_snapshot_id: Arc<Mutex<Option<String>>>,
}

impl RuntimeLifecycle {
    pub fn from_env() -> Self {
        let slot = std::env::var("ASTMORA_NEXT_SLOT")
            .ok()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "standalone".to_owned());
        let shadow_mode = env_flag_enabled("ASTMORA_NEXT_SHADOW_MODE");
        let standby = env_flag_enabled("ASTMORA_NEXT_STANDBY");
        Self {
            slot,
            shadow_mode,
            started_at: Utc::now(),
            draining: Arc::new(AtomicBool::new(false)),
            scheduler_active: Arc::new(AtomicBool::new(!shadow_mode && !standby)),
            scheduler_disabled_by_host: Arc::new(AtomicBool::new(false)),
            recovered_snapshot_id: Arc::new(Mutex::new(None)),
        }
    }

    pub fn for_test() -> Self {
        Self {
            slot: "test".to_owned(),
            shadow_mode: false,
            started_at: Utc::now(),
            draining: Arc::new(AtomicBool::new(false)),
            scheduler_active: Arc::new(AtomicBool::new(true)),
            scheduler_disabled_by_host: Arc::new(AtomicBool::new(false)),
            recovered_snapshot_id: Arc::new(Mutex::new(None)),
        }
    }
}

fn env_flag_enabled(name: &str) -> bool {
    std::env::var(name)
        .ok()
        .is_some_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "true" | "yes"))
}

impl Runtime {
    pub fn is_shadow_mode(&self) -> bool {
        self.lifecycle.shadow_mode
    }

    pub fn is_standby(&self) -> bool {
        !self.lifecycle.shadow_mode && !self.is_scheduler_active()
    }

    pub fn is_draining(&self) -> bool {
        self.lifecycle.draining.load(Ordering::Acquire)
    }

    pub fn is_scheduler_active(&self) -> bool {
        self.lifecycle.scheduler_active.load(Ordering::Acquire)
    }

    /// Record whether the host launcher intentionally skipped spawning `spawn_scheduler()`
    /// (e.g. `ASTMORA_ENV=dev` without `ASTMORA_DEV_SCHEDULER=1`). Kept separate from
    /// `scheduler_active` so standby / blue-green takeover semantics stay untouched.
    pub fn set_scheduler_disabled_by_host(&self, disabled: bool) {
        self.lifecycle
            .scheduler_disabled_by_host
            .store(disabled, Ordering::Release);
    }

    /// True when the background Agent schedule loop is genuinely able to fire due schedules.
    pub fn is_agent_scheduler_running(&self) -> bool {
        self.is_scheduler_active()
            && !self
                .lifecycle
                .scheduler_disabled_by_host
                .load(Ordering::Acquire)
    }

    pub fn set_draining(&self, draining: bool) -> RuntimeStatus {
        self.lifecycle.draining.store(draining, Ordering::Release);
        self.runtime_status()
    }

    /// Live operational status used by the Blue-Green Gateway for drain polling and watchdog checks.
    pub fn runtime_status(&self) -> RuntimeStatus {
        let active_turns = self.active_turn_count();
        let active_forks = self.forks.running_count();
        let active_background_jobs = self.active_background_jobs();
        let inflight_compacts = self.tasks.count_inflight_compacts();
        let idle_for_upgrade = active_turns == 0
            && active_forks == 0
            && active_background_jobs == 0
            && inflight_compacts == 0;
        let recovered_snapshot_id = self
            .lifecycle
            .recovered_snapshot_id
            .lock()
            .expect("lifecycle snapshot mutex poisoned")
            .clone();

        RuntimeStatus {
            pid: std::process::id(),
            slot: self.lifecycle.slot.clone(),
            version: env!("CARGO_PKG_VERSION").to_owned(),
            git_sha: env!("ASTMORA_NEXT_GIT_SHA").to_owned(),
            build_unix: env!("ASTMORA_NEXT_BUILD_UNIX").to_owned(),
            started_at: self.lifecycle.started_at,
            shadow_mode: self.lifecycle.shadow_mode,
            standby: self.is_standby(),
            draining: self.is_draining(),
            active_turns,
            active_forks,
            active_background_jobs,
            inflight_compacts,
            idle_for_upgrade,
            panic_count: process_panic_count(),
            recovered_snapshot_id,
        }
    }

    /// Activate a standby slot (or recover a pending `soul_snapshot.json` on startup):
    /// 1. Rejects shadow-mode instances so test twins can never take over production;
    /// 2. Runs orphan task/session cleanup once against production `.data/`;
    /// 3. Consumes `.data/hub/soul_snapshot.json` when pending/rolled_back, injects the
    ///    continuity briefing into `intelligence-hub/main`, records SQLite `run_events`,
    ///    and emits `RuntimeEvent::SoulTakeoverRecovered`;
    /// 4. Enables the background scheduler loop.
    pub async fn activate(&self, wake_hub: bool) -> Result<RuntimeStatus, DomainError> {
        if self.lifecycle.shadow_mode {
            return Err(DomainError::InvalidInput(
                "cannot activate a shadow-mode twin instance".into(),
            ));
        }

        let was_active = self.lifecycle.scheduler_active.swap(true, Ordering::AcqRel);
        self.lifecycle.draining.store(false, Ordering::Release);

        if !was_active {
            if let Ok((recovered_tasks, cleaned_sessions)) = self.recover_on_startup().await {
                if recovered_tasks > 0 || cleaned_sessions > 0 {
                    tracing::warn!(
                        slot = %self.lifecycle.slot,
                        recovered_tasks,
                        cleaned_sessions,
                        "recovered stale in-flight tasks / orphan sessions on slot activation"
                    );
                }
            }
        }

        let recovered_snap = self.consume_soul_snapshot().await?;
        if wake_hub {
            if let Some(snap) = recovered_snap {
                self.spawn_post_takeover_hub_wake(snap);
            }
        }

        tracing::info!(
            slot = %self.lifecycle.slot,
            git_sha = env!("ASTMORA_NEXT_GIT_SHA"),
            "runtime slot activated"
        );
        Ok(self.runtime_status())
    }

    /// Consume `.data/hub/soul_snapshot.json` if its status is `"pending"` or `"rolled_back"`,
    /// restoring continuity context into `intelligence-hub/main` and marking it `"recovered"`.
    pub async fn consume_soul_snapshot(&self) -> Result<Option<SoulSnapshot>, DomainError> {
        if self.lifecycle.shadow_mode {
            return Ok(None);
        }
        let data_dir = self.agents.paths().data_dir();
        let Some(mut snap) = read_soul_snapshot(data_dir)? else {
            return Ok(None);
        };
        if snap.status != "pending" && snap.status != "rolled_back" {
            return Ok(None);
        }

        let is_rollback = snap.status == "rolled_back" || snap.rollback_reason.is_some();
        let message = format_takeover_handoff_message(&snap, &self.lifecycle.slot, is_rollback);

        self.inject_system_wake_entry(HUB_AGENT_ID, BRAIN_OPS_SESSION_ID, &message)
            .await?;

        let event_type = if is_rollback {
            "soul_takeover_rolled_back"
        } else {
            "soul_takeover_recovered"
        };
        let _ = self.archive.record_event(
            HUB_AGENT_ID,
            BRAIN_OPS_SESSION_ID,
            event_type,
            &json!({
                "snapshot_id": snap.id,
                "slot": self.lifecycle.slot,
                "git_sha": env!("ASTMORA_NEXT_GIT_SHA"),
                "from_release_id": snap.from_release_id,
                "to_release_id": snap.to_release_id,
                "intent": snap.intent,
                "rollback_reason": snap.rollback_reason,
                "pending_tasks": snap.pending_tasks.len(),
            }),
        );

        snap.status = "recovered".to_owned();
        snap.recovered_at = Some(Utc::now());
        write_soul_snapshot(data_dir, &snap)?;

        {
            let mut guard = self
                .lifecycle
                .recovered_snapshot_id
                .lock()
                .expect("lifecycle snapshot mutex poisoned");
            *guard = Some(snap.id.clone());
        }

        self.publish_event(
            HUB_AGENT_ID,
            &None,
            RuntimeEvent::SoulTakeoverRecovered {
                snapshot_id: snap.id.clone(),
                slot: self.lifecycle.slot.clone(),
                rolled_back: is_rollback,
                intent: snap.intent.clone(),
            },
        );

        Ok(Some(snap))
    }

    fn spawn_post_takeover_hub_wake(&self, snap: SoulSnapshot) {
        let Some(resume_prompt) = snap
            .resume_prompt
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
        else {
            return;
        };
        let runtime = self.clone();
        tokio::spawn(async move {
            let req = super::engine::TurnRequest {
                agent_id: HUB_AGENT_ID.to_owned(),
                session_id: BRAIN_OPS_SESSION_ID.to_owned(),
                message: format!("[Soul Takeover Resume · {}]\n{}", snap.id, resume_prompt),
                images: Vec::new(),
                model_override: None,
            };
            if let Err(err) = runtime.run_turn(req, None).await {
                tracing::warn!(%err, snapshot_id = %snap.id, "post-takeover hub wake turn failed");
            }
        });
    }
}

fn format_takeover_handoff_message(snap: &SoulSnapshot, slot: &str, is_rollback: bool) -> String {
    let mut lines = Vec::new();
    if is_rollback {
        lines.push(format!(
            "[Soul Takeover Rolled Back · snapshot={} · slot={}]",
            snap.id, slot
        ));
        if let Some(reason) = snap.rollback_reason.as_deref() {
            lines.push(format!("- rollback_reason: {reason}"));
        }
        lines.push(
            "- 注意：已自动回滚回上一代稳定版本，禁止无人值守无限重试，请先分析原因并修复后再发起新验身。"
                .to_owned(),
        );
    } else {
        lines.push(format!(
            "[Soul Takeover Recovered · snapshot={} · slot={} · git_sha={}]",
            snap.id,
            slot,
            env!("ASTMORA_NEXT_GIT_SHA")
        ));
    }
    lines.push(format!("- intent: {}", snap.intent));
    if let (Some(from), Some(to)) = (
        snap.from_release_id.as_deref(),
        snap.to_release_id.as_deref(),
    ) {
        lines.push(format!("- release: `{from}` -> `{to}`"));
    }
    if !snap.verification_summary.trim().is_empty() {
        lines.push(format!(
            "- verification_summary: {}",
            snap.verification_summary.trim()
        ));
    }
    if let Some(backup) = snap.backup_dir.as_deref() {
        lines.push(format!("- pre_takeover_backup: `{backup}`"));
    }
    if !snap.pending_tasks.is_empty() {
        lines.push("- pending_tasks_to_resume:".to_owned());
        for task in &snap.pending_tasks {
            lines.push(format!(
                "  - {}/{} (cap={}): {}",
                task.agent_id,
                task.session_id,
                task.capability.as_deref().unwrap_or("none"),
                task.goal
            ));
        }
    }
    if let Some(resume) = snap
        .resume_prompt
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        lines.push(format!("- next_action: {resume}"));
    }
    lines.join("\n")
}
