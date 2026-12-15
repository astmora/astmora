//! Unified 3-Lane Persistent Job Store (`immediate` | `scheduled` | `long_term`).
//!
//! All asynchronous execution across Astmora converges onto this single table:
//! - `immediate`: ready for 0-Token pump execution, ordered by priority + FIFO,
//!   serialized per `(agent_id, concurrency_key)`.
//! - `scheduled`: time-gated (one-shot delay, retry backoff, or 5-field cron).
//!   Automatically promoted to `immediate` when `run_at <= now`.
//! - `long_term`: strategic backlog per agent; promoted/decomposed into `scheduled`
//!   or `immediate` child jobs by `brain-dispatch`.

use std::collections::{BTreeMap, HashSet};

use chrono::{DateTime, Duration, Utc};
use rusqlite::{params, OptionalExtension, Row};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use uuid::Uuid;

use astmora_core::domain::{
    cron::{next_after, normalize_cron, parse_cron},
    SharedSqlite,
};

use super::schema::AUTONOMY_SCHEMA_SQL;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JobLane {
    Immediate,
    Scheduled,
    LongTerm,
}

impl JobLane {
    pub fn parse(raw: &str) -> Result<Self, String> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "immediate" | "now" | "fast" => Ok(Self::Immediate),
            "scheduled" | "schedule" | "delayed" | "timer" => Ok(Self::Scheduled),
            "long_term" | "long-term" | "longterm" | "backlog" | "strategy" => Ok(Self::LongTerm),
            other => Err(format!(
                "invalid job lane `{other}` (expected immediate | scheduled | long_term)"
            )),
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Immediate => "immediate",
            Self::Scheduled => "scheduled",
            Self::LongTerm => "long_term",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JobKind {
    AgentTurn,
    SystemCompact,
    PluginStaging,
    PeerVerify,
}

impl JobKind {
    pub fn parse(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "system_compact" | "compact" => Self::SystemCompact,
            "plugin_staging" | "plugin_evolve" => Self::PluginStaging,
            "peer_verify" | "verify" => Self::PeerVerify,
            _ => Self::AgentTurn,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::AgentTurn => "agent_turn",
            Self::SystemCompact => "system_compact",
            Self::PluginStaging => "plugin_staging",
            Self::PeerVerify => "peer_verify",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JobStatus {
    Queued,
    Running,
    Verifying,
    Done,
    Failed,
    Suspended,
    Blocked,
    Cancelled,
}

impl JobStatus {
    pub fn parse(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "running" => Self::Running,
            "verifying" => Self::Verifying,
            "done" | "completed" => Self::Done,
            "failed" => Self::Failed,
            "suspended" | "escalated" => Self::Suspended,
            "blocked" => Self::Blocked,
            "cancelled" | "canceled" => Self::Cancelled,
            _ => Self::Queued,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Queued => "queued",
            Self::Running => "running",
            Self::Verifying => "verifying",
            Self::Done => "done",
            Self::Failed => "failed",
            Self::Suspended => "suspended",
            Self::Blocked => "blocked",
            Self::Cancelled => "cancelled",
        }
    }

    pub const fn is_terminal(self) -> bool {
        matches!(self, Self::Done | Self::Failed | Self::Cancelled)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct JobRecord {
    pub id: String,
    pub agent_id: String,
    pub lane: JobLane,
    pub kind: JobKind,
    pub parent_job_id: Option<String>,
    pub title: String,
    pub prompt: String,
    pub priority: i64,
    pub concurrency_key: String,
    pub dedup_key: String,
    pub work_dir: String,
    pub run_at: Option<String>,
    pub cron_expr: Option<String>,
    pub verify_spec: Value,
    pub source: String,
    pub external_ref: String,
    pub callback_url: String,
    #[serde(skip_serializing)]
    pub callback_secret: String,
    pub status: JobStatus,
    pub session_id: Option<String>,
    pub model_override: Option<String>,
    pub attempt_count: u32,
    pub max_retries: u32,
    pub golden_sample: bool,
    pub golden_harvested: bool,
    pub failure_class: String,
    pub error_sig: String,
    pub last_error: String,
    pub result_summary: String,
    pub verify_output: String,
    pub injected_gene_ids: Vec<String>,
    pub ops_hint: String,
    pub created_at: String,
    pub started_at: Option<String>,
    pub finished_at: Option<String>,
    pub updated_at: String,
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct EnqueueJobInput {
    pub agent_id: String,
    #[serde(default)]
    pub lane: Option<String>,
    #[serde(default)]
    pub kind: Option<String>,
    #[serde(default)]
    pub parent_job_id: Option<String>,
    pub title: String,
    pub prompt: String,
    #[serde(default)]
    pub priority: Option<i64>,
    #[serde(default)]
    pub concurrency_key: Option<String>,
    #[serde(default)]
    pub dedup_key: Option<String>,
    #[serde(default)]
    pub work_dir: Option<String>,
    #[serde(default)]
    pub run_at: Option<String>,
    #[serde(default)]
    pub delay_secs: Option<i64>,
    #[serde(default)]
    pub cron_expr: Option<String>,
    #[serde(default)]
    pub verify_spec: Option<Value>,
    #[serde(default)]
    pub source: Option<String>,
    #[serde(default)]
    pub external_ref: Option<String>,
    #[serde(default)]
    pub callback_url: Option<String>,
    #[serde(default)]
    pub callback_secret: Option<String>,
    #[serde(default)]
    pub model_override: Option<String>,
    #[serde(default)]
    pub max_retries: Option<u32>,
}

#[derive(Clone, Debug, Default)]
pub struct JobFilter {
    pub agent_id: Option<String>,
    pub lane: Option<JobLane>,
    pub status: Option<JobStatus>,
    pub parent_job_id: Option<String>,
    pub limit: usize,
}

#[derive(Clone, Debug, Serialize)]
pub struct EnqueueOutcome {
    pub job: JobRecord,
    pub deduplicated: bool,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct AgentLaneStats {
    pub agent_id: String,
    pub immediate_queued: usize,
    pub running: usize,
    pub verifying: usize,
    pub scheduled_queued: usize,
    pub long_term_queued: usize,
    pub suspended: usize,
    pub blocked: usize,
    pub done_24h: usize,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct QueueStatsSnapshot {
    pub immediate_queued: usize,
    pub running: usize,
    pub verifying: usize,
    pub scheduled_queued: usize,
    pub scheduled_due: usize,
    pub long_term_queued: usize,
    pub suspended: usize,
    pub blocked: usize,
    pub done_total: usize,
    pub golden_unharvested: usize,
    pub per_agent: Vec<AgentLaneStats>,
}

#[derive(Clone)]
pub struct JobStore {
    db: SharedSqlite,
}

impl JobStore {
    pub fn from_shared(db: SharedSqlite) -> Result<Self, String> {
        {
            let conn = db.lock().map_err(|_| "autonomy sqlite mutex poisoned")?;
            conn.execute_batch(AUTONOMY_SCHEMA_SQL)
                .map_err(|e| format!("init autonomy schema: {e}"))?;
        }
        Ok(Self { db })
    }

    pub fn shared_db(&self) -> SharedSqlite {
        self.db.clone()
    }

    /// Enqueue a new job into `immediate`, `scheduled`, or `long_term`.
    /// Enforces 24h `dedup_key` deduplication for non-cancelled/non-done or recently failed identical jobs.
    pub fn enqueue(&self, input: EnqueueJobInput) -> Result<EnqueueOutcome, String> {
        let agent_id = input.agent_id.trim().to_owned();
        if agent_id.is_empty() {
            return Err("agent_id is required".to_owned());
        }
        let title = input.title.trim().to_owned();
        let prompt = input.prompt.trim().to_owned();
        if title.is_empty() && prompt.is_empty() {
            return Err("title or prompt is required".to_owned());
        }
        let final_title = if title.is_empty() {
            prompt.chars().take(72).collect()
        } else {
            title
        };
        let final_prompt = if prompt.is_empty() {
            final_title.clone()
        } else {
            prompt
        };

        let now = Utc::now();
        let now_iso = now.to_rfc3339();

        // Parse optional cron & run_at
        let normalized_cron = match input
            .cron_expr
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            Some(raw) => Some(normalize_cron(raw).map_err(|e| e.to_string())?),
            None => None,
        };

        let mut run_at_dt: Option<DateTime<Utc>> = None;
        if let Some(raw_run_at) = input
            .run_at
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let parsed = DateTime::parse_from_rfc3339(raw_run_at)
                .map(|dt| dt.with_timezone(&Utc))
                .map_err(|e| format!("invalid run_at RFC3339 `{raw_run_at}`: {e}"))?;
            run_at_dt = Some(parsed);
        } else if let Some(delay) = input.delay_secs {
            run_at_dt = Some(now + Duration::seconds(delay.max(0)));
        } else if let Some(ref cron_s) = normalized_cron {
            let parsed = parse_cron(cron_s).map_err(|e| e.to_string())?;
            let next = next_after(&parsed, now)
                .ok_or_else(|| "cron expression does not fire within 2 years".to_owned())?;
            run_at_dt = Some(next);
        }

        // Determine lane automatically if omitted
        let lane = match input.lane.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            Some(raw) => JobLane::parse(raw)?,
            None => {
                if normalized_cron.is_some() || run_at_dt.is_some() {
                    JobLane::Scheduled
                } else {
                    JobLane::Immediate
                }
            }
        };
        if lane == JobLane::Scheduled && run_at_dt.is_none() {
            run_at_dt = Some(now);
        }

        let kind = input
            .kind
            .as_deref()
            .map(JobKind::parse)
            .unwrap_or(JobKind::AgentTurn);
        let priority = input.priority.unwrap_or(50).clamp(0, 100);
        let concurrency_key = input
            .concurrency_key
            .as_deref()
            .map(str::trim)
            .unwrap_or("")
            .to_owned();
        let dedup_key = input
            .dedup_key
            .as_deref()
            .map(str::trim)
            .unwrap_or("")
            .to_owned();
        let work_dir = input
            .work_dir
            .as_deref()
            .map(str::trim)
            .unwrap_or("")
            .to_owned();
        let source = input
            .source
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("user")
            .to_owned();
        let external_ref = input
            .external_ref
            .as_deref()
            .map(str::trim)
            .unwrap_or("")
            .to_owned();
        let callback_url = input
            .callback_url
            .as_deref()
            .map(str::trim)
            .unwrap_or("")
            .to_owned();
        let callback_secret = input
            .callback_secret
            .as_deref()
            .map(str::trim)
            .unwrap_or("")
            .to_owned();
        let model_override = input
            .model_override
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned);
        let max_retries = input.max_retries.unwrap_or(3).clamp(1, 10);
        validate_optional_verify_spec(input.verify_spec.as_ref())?;
        let verify_spec_val = input.verify_spec.unwrap_or_else(|| json!({}));
        let verify_spec_json =
            serde_json::to_string(&verify_spec_val).unwrap_or_else(|_| "{}".to_owned());

        let conn = self.db.lock().map_err(|_| "autonomy sqlite mutex poisoned")?;

        // 24h dedup check: if an active or recently suspended/failed job with the same dedup_key exists, return it.
        if !dedup_key.is_empty() {
            let cutoff = (now - Duration::hours(24)).to_rfc3339();
            let existing: Option<JobRecord> = conn
                .query_row(
                    "SELECT * FROM jobs
                     WHERE dedup_key = ?1
                       AND created_at >= ?2
                       AND status IN ('queued', 'running', 'verifying', 'suspended', 'blocked')
                     ORDER BY created_at DESC
                     LIMIT 1",
                    params![dedup_key, cutoff],
                    row_to_job,
                )
                .optional()
                .map_err(|e| format!("dedup query failed: {e}"))?;
            if let Some(job) = existing {
                return Ok(EnqueueOutcome {
                    job,
                    deduplicated: true,
                });
            }
        }

        let id = format!("job_{}", &Uuid::new_v4().simple().to_string()[..12]);
        let run_at_iso = run_at_dt.map(|dt| dt.to_rfc3339());

        conn.execute(
            "INSERT INTO jobs (
                id, agent_id, lane, kind, parent_job_id, title, prompt, priority,
                concurrency_key, dedup_key, work_dir, run_at, cron_expr, verify_spec_json,
                source, external_ref, callback_url, callback_secret, status, model_override,
                max_retries, created_at, updated_at
             ) VALUES (
                ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8,
                ?9, ?10, ?11, ?12, ?13, ?14,
                ?15, ?16, ?17, ?18, 'queued', ?19,
                ?20, ?21, ?21
             )",
            params![
                id,
                agent_id,
                lane.as_str(),
                kind.as_str(),
                input.parent_job_id,
                final_title,
                final_prompt,
                priority,
                concurrency_key,
                dedup_key,
                work_dir,
                run_at_iso,
                normalized_cron,
                verify_spec_json,
                source,
                external_ref,
                callback_url,
                callback_secret,
                model_override,
                max_retries as i64,
                now_iso,
            ],
        )
        .map_err(|e| format!("insert job failed: {e}"))?;

        let job = conn
            .query_row("SELECT * FROM jobs WHERE id = ?1", params![id], row_to_job)
            .map_err(|e| format!("reload inserted job: {e}"))?;

        Ok(EnqueueOutcome {
            job,
            deduplicated: false,
        })
    }

    pub fn get(&self, id: &str) -> Result<Option<JobRecord>, String> {
        let conn = self.db.lock().map_err(|_| "autonomy sqlite mutex poisoned")?;
        conn.query_row("SELECT * FROM jobs WHERE id = ?1", params![id.trim()], row_to_job)
            .optional()
            .map_err(|e| format!("get job: {e}"))
    }

    pub fn list(&self, filter: JobFilter) -> Result<Vec<JobRecord>, String> {
        let conn = self.db.lock().map_err(|_| "autonomy sqlite mutex poisoned")?;
        let mut sql = String::from("SELECT * FROM jobs WHERE 1=1");
        let mut vals: Vec<rusqlite::types::Value> = Vec::new();
        if let Some(ref aid) = filter.agent_id {
            if !aid.trim().is_empty() {
                sql.push_str(" AND agent_id = ?");
                vals.push(rusqlite::types::Value::Text(aid.trim().to_owned()));
            }
        }
        if let Some(lane) = filter.lane {
            sql.push_str(" AND lane = ?");
            vals.push(rusqlite::types::Value::Text(lane.as_str().to_owned()));
        }
        if let Some(status) = filter.status {
            sql.push_str(" AND status = ?");
            vals.push(rusqlite::types::Value::Text(status.as_str().to_owned()));
        }
        if let Some(ref parent) = filter.parent_job_id {
            if !parent.trim().is_empty() {
                sql.push_str(" AND parent_job_id = ?");
                vals.push(rusqlite::types::Value::Text(parent.trim().to_owned()));
            }
        }
        sql.push_str(" ORDER BY priority DESC, created_at DESC LIMIT ?");
        let lim = if filter.limit == 0 {
            100
        } else {
            filter.limit.min(500)
        };
        vals.push(rusqlite::types::Value::Integer(lim as i64));

        let mut stmt = conn.prepare(&sql).map_err(|e| format!("list jobs prepare: {e}"))?;
        let rows = stmt
            .query_map(rusqlite::params_from_iter(vals.iter()), row_to_job)
            .map_err(|e| format!("list jobs query: {e}"))?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r.map_err(|e| format!("decode job row: {e}"))?);
        }
        Ok(out)
    }

    /// Promote a `long_term` (or `scheduled`) job into `immediate` or `scheduled`.
    /// When `spawn_child = true`, keeps the parent `long_term` goal intact and creates a linked child job.
    #[allow(clippy::too_many_arguments)]
    pub fn promote(
        &self,
        job_id: &str,
        target_lane: JobLane,
        spawn_child: bool,
        override_title: Option<&str>,
        override_prompt: Option<&str>,
        delay_secs: Option<i64>,
        priority: Option<i64>,
        verify_spec: Option<Value>,
        source: &str,
    ) -> Result<JobRecord, String> {
        let Some(parent) = self.get(job_id)? else {
            return Err(format!("job `{job_id}` not found"));
        };
        if target_lane == JobLane::LongTerm {
            return Err("target_lane must be `immediate` or `scheduled`".to_owned());
        }
        if spawn_child {
            let child_in = EnqueueJobInput {
                agent_id: parent.agent_id.clone(),
                lane: Some(target_lane.as_str().to_owned()),
                kind: Some(parent.kind.as_str().to_owned()),
                parent_job_id: Some(parent.id.clone()),
                title: override_title
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or(&parent.title)
                    .to_owned(),
                prompt: override_prompt
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or(&parent.prompt)
                    .to_owned(),
                priority: priority.or(Some(parent.priority)),
                concurrency_key: Some(parent.concurrency_key.clone()),
                dedup_key: None,
                work_dir: Some(parent.work_dir.clone()),
                run_at: None,
                delay_secs,
                cron_expr: None,
                verify_spec: verify_spec.or_else(|| Some(parent.verify_spec.clone())),
                source: Some(source.to_owned()),
                external_ref: Some(parent.external_ref.clone()),
                callback_url: Some(parent.callback_url.clone()),
                callback_secret: Some(parent.callback_secret.clone()),
                model_override: parent.model_override.clone(),
                max_retries: Some(parent.max_retries),
            };
            return Ok(self.enqueue(child_in)?.job);
        }

        let now = Utc::now();
        let run_at_iso = if target_lane == JobLane::Scheduled {
            Some((now + Duration::seconds(delay_secs.unwrap_or(0).max(0))).to_rfc3339())
        } else {
            None
        };
        let next_prio = priority.unwrap_or(parent.priority).clamp(0, 100);
        validate_optional_verify_spec(verify_spec.as_ref())?;
        let next_verify = verify_spec
            .map(|v| serde_json::to_string(&v).unwrap_or_else(|_| "{}".to_owned()));
        let conn = self.db.lock().map_err(|_| "autonomy sqlite mutex poisoned")?;
        conn.execute(
            "UPDATE jobs
             SET lane = ?1,
                 status = 'queued',
                 priority = ?2,
                 run_at = ?3,
                 title = COALESCE(?4, title),
                 prompt = COALESCE(?5, prompt),
                 verify_spec_json = COALESCE(?6, verify_spec_json),
                 updated_at = ?7
             WHERE id = ?8",
            params![
                target_lane.as_str(),
                next_prio,
                run_at_iso,
                override_title.map(str::trim).filter(|s| !s.is_empty()),
                override_prompt.map(str::trim).filter(|s| !s.is_empty()),
                next_verify,
                now.to_rfc3339(),
                parent.id,
            ],
        )
        .map_err(|e| format!("promote job update: {e}"))?;
        conn.query_row("SELECT * FROM jobs WHERE id = ?1", params![parent.id], row_to_job)
            .map_err(|e| format!("reload promoted job: {e}"))
    }

    /// 0-Token clock tick: move due one-shot `scheduled` jobs into `immediate`,
    /// and for recurring `cron_expr` jobs spawn an `immediate` child while advancing `run_at`.
    pub fn promote_due_scheduled(&self, now: DateTime<Utc>) -> Result<Vec<JobRecord>, String> {
        let now_iso = now.to_rfc3339();
        let due_jobs: Vec<JobRecord> = {
            let conn = self.db.lock().map_err(|_| "autonomy sqlite mutex poisoned")?;
            let mut stmt = conn
                .prepare(
                    "SELECT * FROM jobs
                     WHERE lane = 'scheduled'
                       AND status = 'queued'
                       AND run_at IS NOT NULL
                       AND run_at <= ?1
                     ORDER BY priority DESC, run_at ASC
                     LIMIT 32",
                )
                .map_err(|e| format!("due scheduled prepare: {e}"))?;
            let rows = stmt
                .query_map(params![now_iso], row_to_job)
                .map_err(|e| format!("due scheduled query: {e}"))?;
            let mut out = Vec::new();
            for r in rows {
                out.push(r.map_err(|e| format!("decode scheduled row: {e}"))?);
            }
            out
        };

        let mut promoted = Vec::new();
        for job in due_jobs {
            if let Some(ref cron_s) = job.cron_expr {
                // Spawn one immediate execution child and advance recurring parent's run_at.
                let next_run = parse_cron(cron_s)
                    .ok()
                    .and_then(|parsed| next_after(&parsed, now));
                {
                    let conn = self.db.lock().map_err(|_| "autonomy sqlite mutex poisoned")?;
                    if let Some(nr) = next_run {
                        let _ = conn.execute(
                            "UPDATE jobs SET run_at = ?1, updated_at = ?2 WHERE id = ?3",
                            params![nr.to_rfc3339(), now_iso, job.id],
                        );
                    } else {
                        let _ = conn.execute(
                            "UPDATE jobs SET status = 'done', finished_at = ?1, updated_at = ?1 WHERE id = ?2",
                            params![now_iso, job.id],
                        );
                    }
                }
                let child = self.promote(
                    &job.id,
                    JobLane::Immediate,
                    true,
                    None,
                    None,
                    None,
                    Some(job.priority),
                    None,
                    "cron_clock",
                )?;
                promoted.push(child);
            } else {
                let conn = self.db.lock().map_err(|_| "autonomy sqlite mutex poisoned")?;
                conn.execute(
                    "UPDATE jobs SET lane = 'immediate', run_at = NULL, updated_at = ?1 WHERE id = ?2 AND status = 'queued'",
                    params![now_iso, job.id],
                )
                .map_err(|e| format!("promote due job: {e}"))?;
                if let Some(updated) = conn
                    .query_row("SELECT * FROM jobs WHERE id = ?1", params![job.id], row_to_job)
                    .optional()
                    .map_err(|e| format!("reload due job: {e}"))?
                {
                    promoted.push(updated);
                }
            }
        }
        Ok(promoted)
    }

    /// Claim the highest-priority runnable `immediate` job whose `agent_id` and `concurrency_key`
    /// are not currently busy. Atomically sets `status = 'running'` and increments `attempt_count`.
    pub fn claim_next_runnable(
        &self,
        busy_agents: &HashSet<String>,
        busy_concurrency_keys: &HashSet<String>,
    ) -> Result<Option<JobRecord>, String> {
        let now_iso = Utc::now().to_rfc3339();
        let conn = self.db.lock().map_err(|_| "autonomy sqlite mutex poisoned")?;

        // Also include any DB-level running/verifying locks so multi-callers stay serialized.
        let mut active_agents = busy_agents.clone();
        let mut active_keys = busy_concurrency_keys.clone();
        {
            let mut stmt = conn
                .prepare("SELECT agent_id, concurrency_key FROM jobs WHERE status IN ('running', 'verifying')")
                .map_err(|e| format!("scan running locks: {e}"))?;
            let rows = stmt
                .query_map([], |row| {
                    Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
                })
                .map_err(|e| format!("query running locks: {e}"))?;
            for r in rows.flatten() {
                active_agents.insert(r.0);
                if !r.1.is_empty() {
                    active_keys.insert(r.1);
                }
            }
        }

        let mut stmt = conn
            .prepare(
                "SELECT * FROM jobs
                 WHERE lane = 'immediate' AND status = 'queued'
                 ORDER BY priority DESC, created_at ASC
                 LIMIT 64",
            )
            .map_err(|e| format!("scan immediate queue: {e}"))?;
        let candidates = stmt
            .query_map([], row_to_job)
            .map_err(|e| format!("query immediate queue: {e}"))?;

        let mut chosen: Option<JobRecord> = None;
        for c in candidates {
            let job = c.map_err(|e| format!("decode candidate job: {e}"))?;
            if active_agents.contains(&job.agent_id) {
                continue;
            }
            if !job.concurrency_key.is_empty() && active_keys.contains(&job.concurrency_key) {
                continue;
            }
            chosen = Some(job);
            break;
        }
        drop(stmt);

        let Some(job) = chosen else {
            return Ok(None);
        };

        let updated = conn
            .execute(
                "UPDATE jobs
                 SET status = 'running',
                     attempt_count = attempt_count + 1,
                     started_at = COALESCE(started_at, ?1),
                     finished_at = NULL,
                     updated_at = ?1
                 WHERE id = ?2 AND status = 'queued'",
                params![now_iso, job.id],
            )
            .map_err(|e| format!("claim job update: {e}"))?;
        if updated == 0 {
            return Ok(None);
        }

        let claimed = conn
            .query_row("SELECT * FROM jobs WHERE id = ?1", params![job.id], row_to_job)
            .map_err(|e| format!("reload claimed job: {e}"))?;
        Ok(Some(claimed))
    }

    pub fn mark_verifying(
        &self,
        job_id: &str,
        session_id: &str,
        result_summary: &str,
        injected_gene_ids: &[String],
    ) -> Result<(), String> {
        let now_iso = Utc::now().to_rfc3339();
        let genes_json = serde_json::to_string(injected_gene_ids).unwrap_or_else(|_| "[]".into());
        let conn = self.db.lock().map_err(|_| "autonomy sqlite mutex poisoned")?;
        conn.execute(
            "UPDATE jobs
             SET status = 'verifying',
                 session_id = ?1,
                 result_summary = ?2,
                 injected_gene_ids_json = ?3,
                 updated_at = ?4
             -- Anti-resurrection guard: a cancelled/done job must never be
             -- overwritten back to `verifying` by an in-flight coroutine.
             WHERE id = ?5 AND status NOT IN ('cancelled', 'done')",
            params![session_id, result_summary, genes_json, now_iso, job_id],
        )
        .map_err(|e| format!("mark_verifying: {e}"))?;
        Ok(())
    }

    /// Marks job as `done`. If `attempt_count >= 2`, automatically flags `golden_sample = 1`
    /// so the 0-Token SignalHarvester picks it up as a verified self-correction learning sample!
    pub fn mark_done(&self, job_id: &str, verify_output: &str) -> Result<JobRecord, String> {
        let now_iso = Utc::now().to_rfc3339();
        let conn = self.db.lock().map_err(|_| "autonomy sqlite mutex poisoned")?;
        conn.execute(
            "UPDATE jobs
             SET status = 'done',
                 verify_output = ?1,
                 golden_sample = CASE WHEN attempt_count >= 2 THEN 1 ELSE golden_sample END,
                 finished_at = ?2,
                 updated_at = ?2
             -- Anti-resurrection guard: cancelled jobs stay cancelled.
             WHERE id = ?3 AND status NOT IN ('cancelled', 'done')",
            params![verify_output, now_iso, job_id],
        )
        .map_err(|e| format!("mark_done: {e}"))?;
        conn.query_row("SELECT * FROM jobs WHERE id = ?1", params![job_id], row_to_job)
            .map_err(|e| format!("reload done job: {e}"))
    }

    /// Schedule a backoff retry into the `scheduled` lane.
    /// If `refund_attempt` is true (e.g., transient infra 429/timeout), decrements `attempt_count`
    /// so infrastructure glitches do not exhaust the agent's retry budget.
    #[allow(clippy::too_many_arguments)]
    pub fn schedule_retry(
        &self,
        job_id: &str,
        failure_class: &str,
        error_sig: &str,
        last_error: &str,
        verify_output: &str,
        backoff_secs: u64,
        refund_attempt: bool,
    ) -> Result<JobRecord, String> {
        let now = Utc::now();
        let run_at_iso = (now + Duration::seconds(backoff_secs as i64)).to_rfc3339();
        let now_iso = now.to_rfc3339();
        let conn = self.db.lock().map_err(|_| "autonomy sqlite mutex poisoned")?;
        conn.execute(
            "UPDATE jobs
             SET lane = 'scheduled',
                 status = 'queued',
                 run_at = ?1,
                 failure_class = ?2,
                 error_sig = ?3,
                 last_error = ?4,
                 verify_output = ?5,
                 attempt_count = CASE WHEN ?6 = 1 AND attempt_count > 0 THEN attempt_count - 1 ELSE attempt_count END,
                 finished_at = NULL,
                 updated_at = ?7
             -- Anti-resurrection guard: cancelled/done jobs are never retried.
             WHERE id = ?8 AND status NOT IN ('cancelled', 'done')",
            params![
                run_at_iso,
                failure_class,
                error_sig,
                last_error,
                verify_output,
                if refund_attempt { 1 } else { 0 },
                now_iso,
                job_id,
            ],
        )
        .map_err(|e| format!("schedule_retry: {e}"))?;
        conn.query_row("SELECT * FROM jobs WHERE id = ?1", params![job_id], row_to_job)
            .map_err(|e| format!("reload retry job: {e}"))
    }

    pub fn mark_suspended(
        &self,
        job_id: &str,
        failure_class: &str,
        error_sig: &str,
        last_error: &str,
        verify_output: &str,
    ) -> Result<JobRecord, String> {
        let now_iso = Utc::now().to_rfc3339();
        let conn = self.db.lock().map_err(|_| "autonomy sqlite mutex poisoned")?;
        conn.execute(
            "UPDATE jobs
             SET status = 'suspended',
                 failure_class = ?1,
                 error_sig = ?2,
                 last_error = ?3,
                 verify_output = ?4,
                 updated_at = ?5
             -- Anti-resurrection guard: cancelled/done jobs stay terminal.
             WHERE id = ?6 AND status NOT IN ('cancelled', 'done')",
            params![failure_class, error_sig, last_error, verify_output, now_iso, job_id],
        )
        .map_err(|e| format!("mark_suspended: {e}"))?;
        conn.query_row("SELECT * FROM jobs WHERE id = ?1", params![job_id], row_to_job)
            .map_err(|e| format!("reload suspended job: {e}"))
    }

    pub fn mark_blocked(&self, job_id: &str, reason: &str) -> Result<JobRecord, String> {
        let now_iso = Utc::now().to_rfc3339();
        let conn = self.db.lock().map_err(|_| "autonomy sqlite mutex poisoned")?;
        conn.execute(
            "UPDATE jobs
             SET status = 'blocked',
                 failure_class = 'env_blocked',
                 last_error = ?1,
                 updated_at = ?2
             -- Anti-resurrection guard: cancelled/done jobs stay terminal.
             WHERE id = ?3 AND status NOT IN ('cancelled', 'done')",
            params![reason, now_iso, job_id],
        )
        .map_err(|e| format!("mark_blocked: {e}"))?;
        conn.query_row("SELECT * FROM jobs WHERE id = ?1", params![job_id], row_to_job)
            .map_err(|e| format!("reload blocked job: {e}"))
    }

    /// Used by `brain-ops` L2 self-healing (or human operator) to inject a corrective hint,
    /// optionally override the model, reset attempt count, and requeue into `immediate` or `scheduled`.
    pub fn requeue_with_hint(
        &self,
        job_id: &str,
        ops_hint: Option<&str>,
        model_override: Option<&str>,
        target_lane: JobLane,
        delay_secs: Option<i64>,
        reset_attempts: bool,
    ) -> Result<JobRecord, String> {
        let now = Utc::now();
        let run_at_iso = if target_lane == JobLane::Scheduled {
            Some((now + Duration::seconds(delay_secs.unwrap_or(5).max(0))).to_rfc3339())
        } else {
            None
        };
        let conn = self.db.lock().map_err(|_| "autonomy sqlite mutex poisoned")?;
        conn.execute(
            "UPDATE jobs
             SET lane = ?1,
                 status = 'queued',
                 run_at = ?2,
                 ops_hint = CASE WHEN ?3 IS NOT NULL AND ?3 <> '' THEN ?3 ELSE ops_hint END,
                 model_override = COALESCE(?4, model_override),
                 max_retries = CASE WHEN ?5 = 1 THEN MAX(max_retries, attempt_count + 2) ELSE max_retries END,
                 error_sig = CASE WHEN ?5 = 1 THEN '' ELSE error_sig END,
                 finished_at = NULL,
                 updated_at = ?6
             WHERE id = ?7",
            params![
                target_lane.as_str(),
                run_at_iso,
                ops_hint.map(str::trim),
                model_override.map(str::trim).filter(|s| !s.is_empty()),
                if reset_attempts { 1 } else { 0 },
                now.to_rfc3339(),
                job_id,
            ],
        )
        .map_err(|e| format!("requeue_with_hint: {e}"))?;
        conn.query_row("SELECT * FROM jobs WHERE id = ?1", params![job_id], row_to_job)
            .map_err(|e| format!("reload requeued job: {e}"))
    }

    pub fn reprioritize(&self, job_id: &str, priority: i64) -> Result<JobRecord, String> {
        let now_iso = Utc::now().to_rfc3339();
        let conn = self.db.lock().map_err(|_| "autonomy sqlite mutex poisoned")?;
        conn.execute(
            "UPDATE jobs SET priority = ?1, updated_at = ?2 WHERE id = ?3",
            params![priority.clamp(0, 100), now_iso, job_id],
        )
        .map_err(|e| format!("reprioritize: {e}"))?;
        conn.query_row("SELECT * FROM jobs WHERE id = ?1", params![job_id], row_to_job)
            .map_err(|e| format!("reload reprioritized job: {e}"))
    }

    pub fn cancel(&self, job_id: &str, reason: &str) -> Result<JobRecord, String> {
        let now_iso = Utc::now().to_rfc3339();
        let conn = self.db.lock().map_err(|_| "autonomy sqlite mutex poisoned")?;
        conn.execute(
            "UPDATE jobs
             SET status = 'cancelled',
                 last_error = CASE WHEN ?1 <> '' THEN ?1 ELSE last_error END,
                 finished_at = ?2,
                 updated_at = ?2
             WHERE id = ?3",
            params![reason, now_iso, job_id],
        )
        .map_err(|e| format!("cancel job: {e}"))?;
        conn.query_row("SELECT * FROM jobs WHERE id = ?1", params![job_id], row_to_job)
            .map_err(|e| format!("reload cancelled job: {e}"))
    }

    /// Startup crash recovery: any job stuck in `running` or `verifying` when the server
    /// restarted is safely returned to `immediate` / `queued` (refunding the interrupted attempt).
    pub fn recover_interrupted_on_startup(&self) -> Result<usize, String> {
        let now_iso = Utc::now().to_rfc3339();
        let conn = self.db.lock().map_err(|_| "autonomy sqlite mutex poisoned")?;
        let count = conn
            .execute(
                "UPDATE jobs
                 SET lane = 'immediate',
                     status = 'queued',
                     attempt_count = CASE WHEN attempt_count > 0 THEN attempt_count - 1 ELSE 0 END,
                     last_error = CASE WHEN last_error = '' THEN 'recovered after server restart' ELSE last_error END,
                     updated_at = ?1
                 WHERE status IN ('running', 'verifying')",
                params![now_iso],
            )
            .map_err(|e| format!("recover_interrupted_on_startup: {e}"))?;
        Ok(count)
    }

    /// Requeues a job previously blocked by `dirty_repo_guard:` once its git worktree becomes clean.
    pub fn requeue_unblocked_dirty_repo_job(&self, job_id: &str) -> Result<bool, String> {
        let now_iso = Utc::now().to_rfc3339();
        let conn = self.db.lock().map_err(|_| "autonomy sqlite mutex poisoned")?;
        let updated = conn
            .execute(
                "UPDATE jobs
                 SET lane = 'immediate',
                     status = 'queued',
                     failure_class = '',
                     last_error = '',
                     updated_at = ?1
                 WHERE id = ?2
                   AND status = 'blocked'
                   AND last_error LIKE 'dirty_repo_guard:%'",
                params![now_iso, job_id],
            )
            .map_err(|e| format!("requeue_unblocked_dirty_repo_job: {e}"))?;
        Ok(updated > 0)
    }

    /// Live self-healing: recovers a single orphaned `running`/`verifying` job whose worker task
    /// is no longer alive (prevents permanent agent-lane deadlock without requiring a server restart).
    pub fn recover_orphaned_running_job(&self, job_id: &str) -> Result<bool, String> {
        let now_iso = Utc::now().to_rfc3339();
        let conn = self.db.lock().map_err(|_| "autonomy sqlite mutex poisoned")?;
        let updated = conn
            .execute(
                "UPDATE jobs
                 SET lane = 'immediate',
                     status = 'queued',
                     last_error = CASE WHEN last_error = '' THEN 'recovered orphaned running job by watchdog' ELSE last_error END,
                     updated_at = ?1
                 WHERE id = ?2
                   AND status IN ('running', 'verifying')",
                params![now_iso, job_id],
            )
            .map_err(|e| format!("recover_orphaned_running_job: {e}"))?;
        Ok(updated > 0)
    }

    /// Fetch unharvested golden samples (jobs that failed >= 1 time, self-corrected, and passed verification).
    pub fn list_unharvested_golden_samples(&self, limit: usize) -> Result<Vec<JobRecord>, String> {
        let conn = self.db.lock().map_err(|_| "autonomy sqlite mutex poisoned")?;
        let mut stmt = conn
            .prepare(
                "SELECT * FROM jobs
                 WHERE golden_sample = 1 AND golden_harvested = 0 AND status = 'done'
                 ORDER BY finished_at DESC
                 LIMIT ?1",
            )
            .map_err(|e| format!("golden samples prepare: {e}"))?;
        let rows = stmt
            .query_map(params![limit.clamp(1, 50) as i64], row_to_job)
            .map_err(|e| format!("golden samples query: {e}"))?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r.map_err(|e| format!("decode golden job: {e}"))?);
        }
        Ok(out)
    }

    pub fn mark_golden_harvested(&self, job_ids: &[String]) -> Result<(), String> {
        if job_ids.is_empty() {
            return Ok(());
        }
        let now_iso = Utc::now().to_rfc3339();
        let conn = self.db.lock().map_err(|_| "autonomy sqlite mutex poisoned")?;
        for id in job_ids {
            let _ = conn.execute(
                "UPDATE jobs SET golden_harvested = 1, updated_at = ?1 WHERE id = ?2",
                params![now_iso, id],
            );
        }
        Ok(())
    }

    pub fn stats(&self) -> Result<QueueStatsSnapshot, String> {
        let now = Utc::now();
        let now_iso = now.to_rfc3339();
        let cutoff_24h = (now - Duration::hours(24)).to_rfc3339();
        let conn = self.db.lock().map_err(|_| "autonomy sqlite mutex poisoned")?;

        let mut snap = QueueStatsSnapshot::default();
        let mut per_agent: BTreeMap<String, AgentLaneStats> = BTreeMap::new();

        let mut stmt = conn
            .prepare(
                "SELECT agent_id, lane, status, run_at, finished_at, golden_sample, golden_harvested
                 FROM jobs",
            )
            .map_err(|e| format!("stats prepare: {e}"))?;
        let rows = stmt
            .query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, Option<String>>(3)?,
                    row.get::<_, Option<String>>(4)?,
                    row.get::<_, i64>(5)?,
                    row.get::<_, i64>(6)?,
                ))
            })
            .map_err(|e| format!("stats query: {e}"))?;

        for row in rows.flatten() {
            let (aid, lane, status, run_at, finished_at, golden, harvested) = row;
            let entry = per_agent.entry(aid.clone()).or_insert_with(|| AgentLaneStats {
                agent_id: aid,
                ..Default::default()
            });
            match (lane.as_str(), status.as_str()) {
                ("immediate", "queued") => {
                    snap.immediate_queued += 1;
                    entry.immediate_queued += 1;
                }
                ("scheduled", "queued") => {
                    snap.scheduled_queued += 1;
                    entry.scheduled_queued += 1;
                    if run_at.as_deref().is_some_and(|t| t <= now_iso.as_str()) {
                        snap.scheduled_due += 1;
                    }
                }
                ("long_term", "queued") => {
                    snap.long_term_queued += 1;
                    entry.long_term_queued += 1;
                }
                (_, "running") => {
                    snap.running += 1;
                    entry.running += 1;
                }
                (_, "verifying") => {
                    snap.verifying += 1;
                    entry.verifying += 1;
                }
                (_, "suspended") => {
                    snap.suspended += 1;
                    entry.suspended += 1;
                }
                (_, "blocked") => {
                    snap.blocked += 1;
                    entry.blocked += 1;
                }
                (_, "done") => {
                    snap.done_total += 1;
                    if finished_at.as_deref().is_some_and(|t| t >= cutoff_24h.as_str()) {
                        entry.done_24h += 1;
                    }
                    if golden != 0 && harvested == 0 {
                        snap.golden_unharvested += 1;
                    }
                }
                _ => {}
            }
        }
        snap.per_agent = per_agent.into_values().collect();
        Ok(snap)
    }
}

fn row_to_job(row: &Row<'_>) -> rusqlite::Result<JobRecord> {
    let lane_raw: String = row.get("lane")?;
    let kind_raw: String = row.get("kind")?;
    let status_raw: String = row.get("status")?;
    let verify_raw: String = row.get("verify_spec_json")?;
    let genes_raw: String = row.get("injected_gene_ids_json")?;

    Ok(JobRecord {
        id: row.get("id")?,
        agent_id: row.get("agent_id")?,
        lane: JobLane::parse(&lane_raw).unwrap_or(JobLane::Immediate),
        kind: JobKind::parse(&kind_raw),
        parent_job_id: row.get("parent_job_id")?,
        title: row.get("title")?,
        prompt: row.get("prompt")?,
        priority: row.get("priority")?,
        concurrency_key: row.get("concurrency_key")?,
        dedup_key: row.get("dedup_key")?,
        work_dir: row.get("work_dir")?,
        run_at: row.get("run_at")?,
        cron_expr: row.get("cron_expr")?,
        verify_spec: serde_json::from_str(&verify_raw).unwrap_or_else(|_| json!({})),
        source: row.get("source")?,
        external_ref: row.get("external_ref")?,
        callback_url: row.get("callback_url")?,
        callback_secret: row.get("callback_secret")?,
        status: JobStatus::parse(&status_raw),
        session_id: row.get("session_id")?,
        model_override: row.get("model_override")?,
        attempt_count: row.get::<_, i64>("attempt_count")?.max(0) as u32,
        max_retries: row.get::<_, i64>("max_retries")?.max(1) as u32,
        golden_sample: row.get::<_, i64>("golden_sample")? != 0,
        golden_harvested: row.get::<_, i64>("golden_harvested")? != 0,
        failure_class: row.get("failure_class")?,
        error_sig: row.get("error_sig")?,
        last_error: row.get("last_error")?,
        result_summary: row.get("result_summary")?,
        verify_output: row.get("verify_output")?,
        injected_gene_ids: serde_json::from_str(&genes_raw).unwrap_or_default(),
        ops_hint: row.get("ops_hint")?,
        created_at: row.get("created_at")?,
        started_at: row.get("started_at")?,
        finished_at: row.get("finished_at")?,
        updated_at: row.get("updated_at")?,
    })
}

fn validate_optional_verify_spec(spec: Option<&Value>) -> Result<(), String> {
    let Some(v) = spec else {
        return Ok(());
    };
    if let super::verifier::VerifySpec::Invalid { reason } =
        super::verifier::VerifySpec::from_value(v)
    {
        return Err(format!(
            "invalid verify_spec: {reason} (expected object with valid `type`: shell_cmd|http_check|file_exists|peer_verify|all|none)"
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    fn test_store() -> JobStore {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        JobStore::from_shared(Arc::new(Mutex::new(conn))).unwrap()
    }

    #[test]
    fn three_lanes_priority_concurrency_dedup_and_golden_sample() {
        let store = test_store();

        // 1. Long-term goal -> promote into immediate child
        let lt = store
            .enqueue(EnqueueJobInput {
                agent_id: "proj-a".into(),
                lane: Some("long_term".into()),
                title: "Build CLI tool".into(),
                prompt: "Design and implement CLI".into(),
                concurrency_key: Some("repo:a".into()),
                ..Default::default()
            })
            .unwrap()
            .job;
        assert_eq!(lt.lane, JobLane::LongTerm);

        let child = store
            .promote(
                &lt.id,
                JobLane::Immediate,
                true,
                Some("Step 1: scaffold"),
                Some("Create Cargo.toml and main.rs"),
                None,
                Some(80),
                None,
                "brain-dispatch",
            )
            .unwrap();
        assert_eq!(child.lane, JobLane::Immediate);
        assert_eq!(child.parent_job_id.as_deref(), Some(lt.id.as_str()));

        // 2. Dedup guard returns existing active job
        let d1 = store
            .enqueue(EnqueueJobInput {
                agent_id: "proj-a".into(),
                title: "Fix bug".into(),
                prompt: "Fix bug".into(),
                dedup_key: Some("bug-42".into()),
                priority: Some(90),
                concurrency_key: Some("repo:a".into()),
                ..Default::default()
            })
            .unwrap();
        assert!(!d1.deduplicated);
        let d2 = store
            .enqueue(EnqueueJobInput {
                agent_id: "proj-a".into(),
                title: "Fix bug dup".into(),
                prompt: "Fix bug dup".into(),
                dedup_key: Some("bug-42".into()),
                ..Default::default()
            })
            .unwrap();
        assert!(d2.deduplicated);
        assert_eq!(d1.job.id, d2.job.id);

        // 3. Priority + concurrency_key serialization
        let c1 = store
            .claim_next_runnable(&HashSet::new(), &HashSet::new())
            .unwrap()
            .unwrap();
        assert_eq!(c1.id, d1.job.id); // priority 90 > 80
        assert_eq!(c1.attempt_count, 1);

        // Same concurrency_key + same agent must block second claim
        assert!(store
            .claim_next_runnable(&HashSet::new(), &HashSet::new())
            .unwrap()
            .is_none());

        // 4. Retry into scheduled -> promote when due -> pass on attempt 2 -> golden_sample = true
        store
            .schedule_retry(&c1.id, "verify_failed", "sig1", "test failed", "stderr", 0, false)
            .unwrap();
        let due = store.promote_due_scheduled(Utc::now() + Duration::seconds(1)).unwrap();
        assert_eq!(due.len(), 1);
        let c2 = store
            .claim_next_runnable(&HashSet::new(), &HashSet::new())
            .unwrap()
            .unwrap();
        assert_eq!(c2.id, c1.id);
        assert_eq!(c2.attempt_count, 2);

        let done = store.mark_done(&c2.id, "all tests passed").unwrap();
        assert_eq!(done.status, JobStatus::Done);
        assert!(done.golden_sample, "attempt_count >= 2 && done must flag golden_sample");
        assert_eq!(store.list_unharvested_golden_samples(10).unwrap().len(), 1);
    }

    #[test]
    fn startup_recovery_requeues_interrupted_jobs_without_losing_attempts() {
        let store = test_store();
        let j = store
            .enqueue(EnqueueJobInput {
                agent_id: "a1".into(),
                title: "task".into(),
                prompt: "do it".into(),
                ..Default::default()
            })
            .unwrap()
            .job;
        let claimed = store
            .claim_next_runnable(&HashSet::new(), &HashSet::new())
            .unwrap()
            .unwrap();
        assert_eq!(claimed.attempt_count, 1);

        let recovered = store.recover_interrupted_on_startup().unwrap();
        assert_eq!(recovered, 1);
        let after = store.get(&j.id).unwrap().unwrap();
        assert_eq!(after.status, JobStatus::Queued);
        assert_eq!(after.attempt_count, 0);
    }

    #[test]
    fn verify_spec_validation_rejects_malformed_and_accepts_valid_specs() {
        let store = test_store();

        let err = store
            .enqueue(EnqueueJobInput {
                agent_id: "proj-a".into(),
                title: "bad verify".into(),
                prompt: "do it".into(),
                verify_spec: Some(json!({ "cmd": "cargo test" })),
                ..Default::default()
            })
            .unwrap_err();
        assert!(err.contains("invalid verify_spec"), "unexpected err: {err}");

        assert!(store
            .enqueue(EnqueueJobInput {
                agent_id: "proj-a".into(),
                title: "empty verify".into(),
                prompt: "do it".into(),
                verify_spec: Some(json!({})),
                ..Default::default()
            })
            .is_ok());

        let lt = store
            .enqueue(EnqueueJobInput {
                agent_id: "proj-a".into(),
                lane: Some("long_term".into()),
                title: "valid".into(),
                prompt: "later".into(),
                verify_spec: Some(json!({ "type": "shell_cmd", "cmd": "echo ok" })),
                ..Default::default()
            })
            .unwrap()
            .job;

        let promote_err = store
            .promote(
                &lt.id,
                JobLane::Immediate,
                false,
                None,
                None,
                None,
                None,
                Some(json!({ "cmd": "echo missing type" })),
                "test",
            )
            .unwrap_err();
        assert!(
            promote_err.contains("invalid verify_spec"),
            "unexpected promote err: {promote_err}"
        );
    }

    #[test]
    fn cancelled_and_done_jobs_never_resurrect_via_terminal_state_writes() {
        // Anti-resurrection guard (Job 2/2 ⑤): once a job reaches a terminal
        // `cancelled`/`done` status, late writes from in-flight coroutines
        // (mark_verifying / mark_done / schedule_retry / mark_suspended /
        // mark_blocked) must be no-ops so the job can never be resurrected.
        let store = test_store();
        let j = store
            .enqueue(EnqueueJobInput {
                agent_id: "proj-a".into(),
                title: "terminal guard".into(),
                prompt: "do it".into(),
                ..Default::default()
            })
            .unwrap()
            .job;

        // --- cancelled lane ---
        let cancelled = store.cancel(&j.id, "owner cancelled").unwrap();
        assert_eq!(cancelled.status, JobStatus::Cancelled);

        store.mark_verifying(&j.id, "sess-1", "late summary", &[]).unwrap();
        assert_eq!(store.get(&j.id).unwrap().unwrap().status, JobStatus::Cancelled);

        let done_write = store.mark_done(&j.id, "late verify output").unwrap();
        assert_eq!(done_write.status, JobStatus::Cancelled);
        assert_eq!(store.get(&j.id).unwrap().unwrap().status, JobStatus::Cancelled);

        let retried = store
            .schedule_retry(&j.id, "verify_failed", "sig", "late error", "late output", 30, false)
            .unwrap();
        assert_eq!(retried.status, JobStatus::Cancelled);
        assert_eq!(store.get(&j.id).unwrap().unwrap().status, JobStatus::Cancelled);

        let suspended = store
            .mark_suspended(&j.id, "runtime_error", "sig", "late error", "late output")
            .unwrap();
        assert_eq!(suspended.status, JobStatus::Cancelled);

        let blocked = store.mark_blocked(&j.id, "late block reason").unwrap();
        assert_eq!(blocked.status, JobStatus::Cancelled);

        // --- done lane: same guarantee ---
        let j2 = store
            .enqueue(EnqueueJobInput {
                agent_id: "proj-b".into(),
                title: "done guard".into(),
                prompt: "do it".into(),
                ..Default::default()
            })
            .unwrap()
            .job;
        let done = store.mark_done(&j2.id, "all tests passed").unwrap();
        assert_eq!(done.status, JobStatus::Done);

        store.mark_verifying(&j2.id, "sess-2", "late summary", &[]).unwrap();
        assert_eq!(store.get(&j2.id).unwrap().unwrap().status, JobStatus::Done);

        let retried_done = store
            .schedule_retry(&j2.id, "verify_failed", "sig", "late error", "late output", 30, false)
            .unwrap();
        assert_eq!(retried_done.status, JobStatus::Done);

        let suspended_done = store
            .mark_suspended(&j2.id, "runtime_error", "sig", "late error", "late output")
            .unwrap();
        assert_eq!(suspended_done.status, JobStatus::Done);

        let blocked_done = store.mark_blocked(&j2.id, "late block reason").unwrap();
        assert_eq!(blocked_done.status, JobStatus::Done);

        // Running (non-terminal) jobs are still writable: the guard must only
        // protect terminal states, not freeze the whole state machine.
        let j3 = store
            .enqueue(EnqueueJobInput {
                agent_id: "proj-c".into(),
                title: "alive guard".into(),
                prompt: "do it".into(),
                ..Default::default()
            })
            .unwrap()
            .job;
        store
            .claim_next_runnable(&HashSet::new(), &HashSet::new())
            .unwrap()
            .unwrap();
        store.mark_verifying(&j3.id, "sess-3", "summary", &[]).unwrap();
        assert_eq!(store.get(&j3.id).unwrap().unwrap().status, JobStatus::Verifying);
    }

    #[test]
    fn requeue_and_claim_clear_stale_finished_at() {
        let store = test_store();
        let j = store
            .enqueue(EnqueueJobInput {
                agent_id: "proj-finish".into(),
                title: "finish timestamp clear".into(),
                prompt: "do it".into(),
                ..Default::default()
            })
            .unwrap()
            .job;

        let cancelled = store.cancel(&j.id, "manual stop").unwrap();
        assert!(cancelled.finished_at.is_some());

        let requeued = store
            .requeue_with_hint(&j.id, None, None, JobLane::Immediate, None, true)
            .unwrap();
        assert_eq!(requeued.status, JobStatus::Queued);
        assert!(requeued.finished_at.is_none());

        let claimed = store
            .claim_next_runnable(&HashSet::new(), &HashSet::new())
            .unwrap()
            .unwrap();
        assert_eq!(claimed.status, JobStatus::Running);
        assert_eq!(claimed.attempt_count, 1);
        assert!(claimed.finished_at.is_none());

        let retried = store
            .schedule_retry(
                &j.id,
                "runtime_error",
                "turn_timeout",
                "job turn timed out after 420s",
                "",
                10,
                false,
            )
            .unwrap();
        assert_eq!(retried.status, JobStatus::Queued);
        assert_eq!(retried.attempt_count, 1);
        assert!(retried.finished_at.is_none());
    }
}
