//! Layer 0 · 0-Token Homeostasis & Unified Sensor Layer.
//!
//! Pure deterministic Rust sensing (0 LLM tokens):
//! - Queue depths across all 3 lanes + suspended jobs
//! - LLM health & Router quota state
//! - 4-level Energy State Machine (`GREEN` | `YELLOW` | `RED` | `DRAINING`)
//! - Optional git dirty-repo guard for background/low-priority jobs

use std::path::Path;
use std::process::Command;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use astmora_core::domain::{SharedSqlite, SQL_EXCLUDE_INTERNAL_BACKGROUND_SESSIONS};

use crate::http::runtime_overview::query_llm_health;

use super::jobs::{JobStore, QueueStatsSnapshot};

/// Unified 0-Token summary derived from `query_llm_health`, shared by both
/// `autonomy::sensor` and `hub_control::sensor` so health & quota classifications never diverge.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LlmHealthSummary {
    pub llm_all_degraded: bool,
    pub llm_healthy_models: Vec<String>,
    pub quota_exhausted_models: Vec<String>,
}

pub fn summarize_llm_health(llm_health: &Value) -> LlmHealthSummary {
    let models = llm_health["models"].as_array().cloned().unwrap_or_default();
    let llm_healthy_models: Vec<String> = models
        .iter()
        .filter(|m| {
            !m["degraded"].as_bool().unwrap_or(false)
                && !m["quota_exhausted_1h"].as_bool().unwrap_or(false)
                // 24h full-failure guard: keep models whose whole 24h window failed out of
                // the healthy routing list even if the 1h window has gone quiet.
                && !m["full_24h_failure"].as_bool().unwrap_or(false)
        })
        .filter_map(|m| m["model_id"].as_str().map(ToOwned::to_owned))
        .collect();
    let quota_exhausted_models: Vec<String> = models
        .iter()
        .filter(|m| m["quota_exhausted_1h"].as_bool().unwrap_or(false))
        .filter_map(|m| m["model_id"].as_str().map(ToOwned::to_owned))
        .collect();
    let has_degraded_model = models
        .iter()
        .any(|m| m["degraded"].as_bool().unwrap_or(false));
    let llm_all_degraded =
        !models.is_empty() && has_degraded_model && llm_healthy_models.is_empty();

    LlmHealthSummary {
        llm_all_degraded,
        llm_healthy_models,
        quota_exhausted_models,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EnergyState {
    Green,
    Yellow,
    Red,
    Draining,
}

impl EnergyState {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Green => "green",
            Self::Yellow => "yellow",
            Self::Red => "red",
            Self::Draining => "draining",
        }
    }

    pub const fn allows_long_term_promotion(self) -> bool {
        matches!(self, Self::Green)
    }

    pub const fn allows_normal_jobs(self) -> bool {
        matches!(self, Self::Green | Self::Yellow)
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct AutonomySensorSnapshot {
    pub energy: EnergyState,
    pub energy_reason: String,
    pub queues: QueueStatsSnapshot,
    pub llm_all_degraded: bool,
    pub llm_healthy_models: Vec<String>,
    pub quota_exhausted_models: Vec<String>,
    pub recent_friction_6h: usize,
    pub active_genes: usize,
    pub llm_health: Value,
}

pub fn evaluate_energy_state(
    draining: bool,
    llm_all_degraded: bool,
    quota_restricted: bool,
    suspended_jobs: usize,
    recent_friction_6h: usize,
) -> (EnergyState, String) {
    if draining {
        return (EnergyState::Draining, "系统处于排空/升级模式".to_owned());
    }
    if llm_all_degraded {
        return (
            EnergyState::Red,
            "所有活跃模型在近 1h 内均异常退化，已切入保护态（仅允许 brain-ops 自愈）".to_owned(),
        );
    }
    if quota_restricted {
        return (
            EnergyState::Yellow,
            "Router 额度吃紧，已冻结 long_term 自发展并降低低优脉冲优先级".to_owned(),
        );
    }
    if suspended_jobs >= 3 || recent_friction_6h >= 20 {
        return (
            EnergyState::Yellow,
            format!(
                "存在 {suspended_jobs} 个挂起任务 / 近 6h 摩擦 {recent_friction_6h} 次，暂停自发展优先自愈"
            ),
        );
    }
    (EnergyState::Green, "健康充沛，全自主闭环运行中".to_owned())
}

pub fn collect_sensor_snapshot(
    db: &SharedSqlite,
    jobs: &JobStore,
    draining: bool,
    quota_restricted: bool,
) -> AutonomySensorSnapshot {
    let queues = jobs.stats().unwrap_or_default();
    let (llm_health, recent_friction_6h, active_genes) = {
        let conn = db.lock().unwrap_or_else(|e| e.into_inner());
        let health = query_llm_health(&conn);
        let friction_sql = format!(
            "SELECT COUNT(*) FROM session_friction_events
             WHERE created_at >= strftime('%Y-%m-%dT%H:%M:%SZ', 'now', '-6 hours')
               AND {SQL_EXCLUDE_INTERNAL_BACKGROUND_SESSIONS}"
        );
        let friction: i64 = conn
            .query_row(&friction_sql, [], |r| r.get(0))
            .unwrap_or(0);
        let genes: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM gene_fitness WHERE status = 'active'",
                [],
                |r| r.get(0),
            )
            .unwrap_or(0);
        (health, friction.max(0) as usize, genes.max(0) as usize)
    };

    let LlmHealthSummary {
        llm_all_degraded,
        llm_healthy_models,
        quota_exhausted_models,
    } = summarize_llm_health(&llm_health);

    // Quota realism: a model whose 1h window is fully quota-exhausted is an account-level
    // constraint the caller cannot see through the static `quota_restricted` flag. OR-ing it
    // in lets `EnergyState::Yellow` (long_term frozen, low-priority pulses damped) actually
    // engage instead of silently reporting `false` forever.
    let effective_quota_restricted = quota_restricted || !quota_exhausted_models.is_empty();

    let (energy, energy_reason) = evaluate_energy_state(
        draining,
        llm_all_degraded,
        effective_quota_restricted,
        queues.suspended,
        recent_friction_6h,
    );

    AutonomySensorSnapshot {
        energy,
        energy_reason,
        queues,
        llm_all_degraded,
        llm_healthy_models,
        quota_exhausted_models,
        recent_friction_6h,
        active_genes,
        llm_health,
    }
}

/// Returns count of dirty files if `dir` is a git repo with uncommitted changes.
pub fn count_git_dirty_files(dir: &Path) -> Option<usize> {
    if !dir.join(".git").exists() {
        return None;
    }
    let out = Command::new("git")
        .args(["-C", &dir.display().to_string(), "status", "--porcelain"])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let count = String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter(|l| !l.trim().is_empty())
        .count();
    Some(count)
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use astmora_core::domain::{ArchiveStore, NewFrictionEvent};
    use rusqlite::Connection;

    use super::{
        collect_sensor_snapshot, evaluate_energy_state, AutonomySensorSnapshot, EnergyState,
    };
    use crate::autonomy::jobs::JobStore;

    fn open_shared() -> Arc<Mutex<Connection>> {
        Arc::new(Mutex::new(Connection::open_in_memory().unwrap()))
    }

    fn seed_friction_event(db: &Arc<Mutex<Connection>>, agent_id: &str, session_id: &str) {
        let archive = ArchiveStore::from_shared(db.clone()).unwrap();
        archive
            .record_friction_event(&NewFrictionEvent {
                agent_id: agent_id.to_owned(),
                session_id: session_id.to_owned(),
                turn_span_id: "test-span".to_owned(),
                kind: "verify_failed".to_owned(),
                severity: "medium".to_owned(),
                count: 1,
                detail: serde_json::json!({}),
            })
            .unwrap();
    }

    fn create_llm_call_logs_table(conn: &Connection) {
        conn.execute(
            "CREATE TABLE llm_call_logs (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                agent_id TEXT, window_id TEXT,
                model_id TEXT NOT NULL, provider_id TEXT NOT NULL,
                prompt_tokens INTEGER, completion_tokens INTEGER, cached_tokens INTEGER,
                latency_ms INTEGER NOT NULL, status TEXT NOT NULL,
                error_message TEXT, request_body TEXT, response_body TEXT,
                created_at TEXT NOT NULL)",
            [],
        )
        .unwrap();
    }

    fn seed_quota_error_call(conn: &Connection, model: &str) {
        // 2056 Token Plan quota error text — classified quota/billing, so the
        // model surfaces as `quota_exhausted_1h` and never as `degraded`.
        conn.execute(
            "INSERT INTO llm_call_logs (model_id, provider_id, latency_ms, status, error_message, created_at)
             VALUES (?1, 'p', 10, 'error', ?2, strftime('%Y-%m-%dT%H:%M:%SZ','now'))",
            rusqlite::params![
                model,
                "HTTP 500: {\"error\":{\"message\":\"已达到 Token Plan 用量上限：请升级 Token Plan 套餐或购买积分补充用量。 (2056)\",\"code\":\"server_error\"}}"
            ],
        )
        .unwrap();
    }

    fn seed_ok_call(conn: &Connection, model: &str) {
        conn.execute(
            "INSERT INTO llm_call_logs (model_id, provider_id, latency_ms, status, error_message, created_at)
             VALUES (?1, 'p', 10, 'ok', NULL, strftime('%Y-%m-%dT%H:%M:%SZ','now'))",
            rusqlite::params![model],
        )
        .unwrap();
    }

    #[test]
    fn quota_exhausted_models_flip_energy_state_to_yellow() {
        // Job 2/2 ⑦: `quota_restricted` at the call site is a static `false`
        // flag, so a fully quota-exhausted model must OR itself in and let the
        // `EnergyState::Yellow` (long_term frozen) branch actually engage.
        let db = open_shared();
        JobStore::from_shared(db.clone()).unwrap();
        {
            let conn = db.lock().unwrap();
            create_llm_call_logs_table(&conn);
            // Only quota errors on MiniMax-M4 (1h window, 0 ok calls).
            for _ in 0..3 {
                seed_quota_error_call(&conn, "MiniMax-M4");
            }
        }
        let jobs = JobStore::from_shared(db.clone()).unwrap();

        let snap: AutonomySensorSnapshot =
            collect_sensor_snapshot(&db, &jobs, false, false);
        assert!(
            !snap.quota_exhausted_models.is_empty(),
            "MiniMax-M4 must be detected as quota-exhausted"
        );
        assert!(
            !snap.llm_all_degraded,
            "quota-only errors must not poison llm_all_degraded"
        );
        assert_eq!(
            snap.energy,
            EnergyState::Yellow,
            "quota pressure must engage EnergyState::Yellow (long_term frozen)"
        );
    }

    #[test]
    fn recent_friction_6h_excludes_internal_background_sessions() {
        // Job 2/2 ⑥: internal system/background sessions (`brain-*`, `mind-*`,
        // `bg-*`, `compact-*`, `fork-*`) must be excluded from the 6h friction
        // window — they are autonomous maintenance noise, not user friction.
        let db = open_shared();
        JobStore::from_shared(db.clone()).unwrap();
        {
            let conn = db.lock().unwrap();
            create_llm_call_logs_table(&conn);
            seed_ok_call(&conn, "glm-5.3");
        }
        // User-facing friction: 2 events from a real agent session.
        seed_friction_event(&db, "proj-astmora", "job-session-001");
        seed_friction_event(&db, "proj-astmora", "job-session-002");
        // Internal maintenance noise: must be invisible to the sensor.
        seed_friction_event(&db, "hub", "brain-ops-fixed");
        seed_friction_event(&db, "hub", "mind-strategy-77");
        seed_friction_event(&db, "hub", "bg-gatekeeper-incident-ab12cd34");
        seed_friction_event(&db, "hub", "compact-session-9");
        seed_friction_event(&db, "hub", "fork-exploration-3");

        let jobs = JobStore::from_shared(db.clone()).unwrap();
        let snap = collect_sensor_snapshot(&db, &jobs, false, false);
        assert_eq!(
            snap.recent_friction_6h, 2,
            "only the 2 user-facing friction events count; brain/mind/bg/compact/fork noise is excluded"
        );
    }

    #[test]
    fn energy_state_quota_restricted_gate_takes_priority_over_friction() {
        // Direct unit contract for the Yellow quota branch: `quota_restricted`
        // alone (e.g. wired from router quota snapshot) is enough to freeze
        // long_term promotion without any suspended jobs or friction.
        let (state, reason) = evaluate_energy_state(false, false, true, 0, 0);
        assert_eq!(state, EnergyState::Yellow);
        assert!(reason.contains("额度"), "unexpected reason: {reason}");

        // Healthy baseline stays green.
        let (green, _) = evaluate_energy_state(false, false, false, 0, 0);
        assert_eq!(green, EnergyState::Green);
    }

    #[test]
    fn summarize_llm_health_unifies_healthy_quota_and_all_degraded_semantics() {
        use super::summarize_llm_health;

        let mixed = serde_json::json!({
            "models": [
                { "model_id": "m-degraded", "degraded": true, "quota_exhausted_1h": false, "full_24h_failure": false },
                { "model_id": "m-quota", "degraded": false, "quota_exhausted_1h": true, "full_24h_failure": false },
                { "model_id": "m-24h-dead", "degraded": false, "quota_exhausted_1h": false, "full_24h_failure": true }
            ]
        });
        let s1 = summarize_llm_health(&mixed);
        assert!(s1.llm_healthy_models.is_empty());
        assert_eq!(s1.quota_exhausted_models, vec!["m-quota"]);
        assert!(
            s1.llm_all_degraded,
            "degraded active model with zero healthy fallback must report llm_all_degraded"
        );

        let with_backup = serde_json::json!({
            "models": [
                { "model_id": "m-degraded", "degraded": true, "quota_exhausted_1h": false, "full_24h_failure": false },
                { "model_id": "m-backup", "degraded": false, "quota_exhausted_1h": false, "full_24h_failure": false }
            ]
        });
        let s2 = summarize_llm_health(&with_backup);
        assert_eq!(s2.llm_healthy_models, vec!["m-backup"]);
        assert!(!s2.llm_all_degraded);
    }
}
