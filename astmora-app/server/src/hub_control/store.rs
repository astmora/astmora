use chrono::Utc;
use rusqlite::params;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

use crate::{
    config::ConfigStore,
    domain::{open_shared_in_memory, DomainError, SharedSqlite},
    runtime::RiskLevel,
};

pub const INTERNAL_HUB_GATEKEEPER_KEY: &str = "hub_gatekeeper_policy";
pub const INTERNAL_HUB_AUTONOMY_KEY: &str = "hub_autonomy_policy";
pub const INTERNAL_HUB_AUTONOMY_STATE_KEY: &str = "hub_autonomy_state";
const MAX_DECISION_RECORDS: usize = 500;

pub fn seed_balanced_if_unset(config: &ConfigStore) -> HubGatekeeperPolicy {
    HubDecisionStore::seed_balanced_if_unset(config)
}

pub fn seed_autonomy_if_unset(config: &ConfigStore) -> HubAutonomyPolicy {
    HubDecisionStore::seed_autonomy_if_unset(config)
}

fn default_approval_timeout_secs() -> u64 {
    60
}

fn default_incident_timeout_secs() -> u64 {
    150
}

fn default_sensor_interval_secs() -> u64 {
    60
}

fn default_self_heal_cooldown_secs() -> u64 {
    900
}

fn default_tactical_interval_secs() -> u64 {
    1_800
}

fn default_reflect_interval_secs() -> u64 {
    21_600
}

fn default_explore_interval_secs() -> u64 {
    86_400
}

fn default_cycle_timeout_secs() -> u64 {
    300
}

fn default_max_daily_cycles() -> usize {
    24
}

fn default_true_bool() -> bool {
    true
}

fn default_brain_max_hot_entries() -> usize {
    12
}

fn default_max_dirty_files_before_freeze() -> usize {
    50
}

fn normalize_opt_model(raw: Option<String>) -> Option<String> {
    raw.map(|s| s.trim().to_owned()).filter(|s| !s.is_empty())
}

/// User-controlled policy governing what `intelligence-hub` may auto-decide or triage.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HubGatekeeperPolicy {
    pub enabled: bool,
    pub intercept_choices: bool,
    pub choice_timeout_secs: u64,
    pub intercept_approvals: bool,
    pub max_auto_approve_risk: RiskLevel,
    pub intercept_incidents: bool,
    pub notify_on_auto_decision: bool,
    #[serde(default = "default_approval_timeout_secs")]
    pub approval_timeout_secs: u64,
    #[serde(default = "default_incident_timeout_secs")]
    pub incident_timeout_secs: u64,
}

impl Default for HubGatekeeperPolicy {
    fn default() -> Self {
        Self::disabled_default()
    }
}

impl HubGatekeeperPolicy {
    pub fn disabled_default() -> Self {
        Self {
            enabled: false,
            intercept_choices: false,
            choice_timeout_secs: 90,
            intercept_approvals: false,
            max_auto_approve_risk: RiskLevel::Medium,
            intercept_incidents: false,
            notify_on_auto_decision: true,
            approval_timeout_secs: default_approval_timeout_secs(),
            incident_timeout_secs: default_incident_timeout_secs(),
        }
    }

    pub fn balanced_default() -> Self {
        Self {
            enabled: true,
            intercept_choices: true,
            choice_timeout_secs: 90,
            intercept_approvals: true,
            max_auto_approve_risk: RiskLevel::Medium,
            intercept_incidents: true,
            notify_on_auto_decision: true,
            approval_timeout_secs: default_approval_timeout_secs(),
            incident_timeout_secs: default_incident_timeout_secs(),
        }
    }

    pub fn sanitize(&mut self) {
        if self.choice_timeout_secs == 0 {
            self.choice_timeout_secs = 90;
        } else {
            self.choice_timeout_secs = self.choice_timeout_secs.clamp(15, 300);
        }
        if self.approval_timeout_secs == 0 {
            self.approval_timeout_secs = default_approval_timeout_secs();
        } else {
            self.approval_timeout_secs = self.approval_timeout_secs.clamp(15, 300);
        }
        if self.incident_timeout_secs == 0 {
            self.incident_timeout_secs = default_incident_timeout_secs();
        } else {
            self.incident_timeout_secs = self.incident_timeout_secs.clamp(30, 600);
        }
        // Hard safety invariant: Critical risk cannot be configured for auto-approval.
        if self.max_auto_approve_risk == RiskLevel::Critical {
            self.max_auto_approve_risk = RiskLevel::High;
        }
    }
}

/// Autonomous strategic-brain loop policy governing `intelligence-hub` proactive cycles.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HubAutonomyPolicy {
    pub enabled: bool,
    #[serde(default = "default_sensor_interval_secs")]
    pub sensor_interval_secs: u64,
    #[serde(default = "default_self_heal_cooldown_secs")]
    pub self_heal_cooldown_secs: u64,
    #[serde(default = "default_tactical_interval_secs")]
    pub tactical_interval_secs: u64,
    #[serde(default = "default_reflect_interval_secs")]
    pub reflect_interval_secs: u64,
    #[serde(default = "default_explore_interval_secs")]
    pub explore_interval_secs: u64,
    #[serde(default = "default_cycle_timeout_secs")]
    pub cycle_timeout_secs: u64,
    #[serde(default = "default_max_daily_cycles")]
    pub max_daily_cycles: usize,
    #[serde(default = "default_true_bool")]
    pub allow_web_exploration: bool,
    #[serde(default = "default_true_bool")]
    pub allow_self_evolution: bool,
    #[serde(default = "default_true_bool")]
    pub allow_auto_circuit_reset: bool,
    #[serde(default = "default_true_bool")]
    pub notify_digest: bool,
    #[serde(default = "default_true_bool")]
    pub hub_only_orchestration: bool,
    #[serde(default = "default_true_bool")]
    pub fixed_brain_windows: bool,
    /// When true (default in production), disables mechanical fixed-interval Hub cron cycles
    /// (`TacticalPlan` / `SelfReflect` / `StrategicExplore`) in favor of Shaniu companion
    /// presence/life-rhythm outreach + event-driven `SelfHeal`.
    #[serde(default = "default_true_bool")]
    pub companion_mode: bool,
    /// Default-off kill switch (owner-gated): only when explicitly enabled may pump 4c wake
    /// `brain-ops` to auto-promote `long_term` coding jobs into `immediate`. Prevents
    /// unattended self-scheduling of coding work without a human decision.
    #[serde(default)]
    pub auto_promote_long_term: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub research_model: Option<String>,
    #[serde(default, alias = "tactical_model", skip_serializing_if = "Option::is_none")]
    pub dispatch_model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub action_model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub forge_model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ops_model: Option<String>,
    #[serde(default = "default_brain_max_hot_entries")]
    pub brain_max_hot_entries: usize,
    #[serde(default = "default_max_dirty_files_before_freeze")]
    pub max_dirty_files_before_freeze: usize,
}

impl Default for HubAutonomyPolicy {
    fn default() -> Self {
        Self::disabled_default()
    }
}

impl HubAutonomyPolicy {
    pub fn disabled_default() -> Self {
        Self {
            enabled: false,
            sensor_interval_secs: default_sensor_interval_secs(),
            self_heal_cooldown_secs: default_self_heal_cooldown_secs(),
            tactical_interval_secs: default_tactical_interval_secs(),
            reflect_interval_secs: default_reflect_interval_secs(),
            explore_interval_secs: default_explore_interval_secs(),
            cycle_timeout_secs: default_cycle_timeout_secs(),
            max_daily_cycles: default_max_daily_cycles(),
            allow_web_exploration: true,
            allow_self_evolution: true,
            allow_auto_circuit_reset: true,
            notify_digest: true,
            hub_only_orchestration: true,
            fixed_brain_windows: true,
            companion_mode: false,
            auto_promote_long_term: false,
            research_model: None,
            dispatch_model: None,
            action_model: None,
            forge_model: None,
            ops_model: None,
            brain_max_hot_entries: default_brain_max_hot_entries(),
            max_dirty_files_before_freeze: default_max_dirty_files_before_freeze(),
        }
    }

    pub fn autonomous_default() -> Self {
        Self {
            enabled: true,
            companion_mode: true,
            ..Self::disabled_default()
        }
    }

    pub fn sanitize(&mut self) {
        self.sensor_interval_secs = if self.sensor_interval_secs == 0 {
            default_sensor_interval_secs()
        } else {
            self.sensor_interval_secs.clamp(15, 3_600)
        };
        self.self_heal_cooldown_secs = if self.self_heal_cooldown_secs == 0 {
            default_self_heal_cooldown_secs()
        } else {
            self.self_heal_cooldown_secs.clamp(60, 86_400)
        };
        self.tactical_interval_secs = if self.tactical_interval_secs == 0 {
            default_tactical_interval_secs()
        } else {
            self.tactical_interval_secs.clamp(120, 86_400)
        };
        self.reflect_interval_secs = if self.reflect_interval_secs == 0 {
            default_reflect_interval_secs()
        } else {
            self.reflect_interval_secs.clamp(300, 604_800)
        };
        self.explore_interval_secs = if self.explore_interval_secs == 0 {
            default_explore_interval_secs()
        } else {
            self.explore_interval_secs.clamp(600, 2_592_000)
        };
        self.cycle_timeout_secs = if self.cycle_timeout_secs == 0 {
            default_cycle_timeout_secs()
        } else {
            self.cycle_timeout_secs.clamp(30, 900)
        };
        self.max_daily_cycles = if self.max_daily_cycles == 0 {
            default_max_daily_cycles()
        } else {
            self.max_daily_cycles.clamp(1, 120)
        };
        self.research_model = normalize_opt_model(self.research_model.take());
        self.dispatch_model = normalize_opt_model(self.dispatch_model.take());
        self.action_model = normalize_opt_model(self.action_model.take());
        self.forge_model = normalize_opt_model(self.forge_model.take());
        self.ops_model = normalize_opt_model(self.ops_model.take());
        self.brain_max_hot_entries = if self.brain_max_hot_entries == 0 {
            default_brain_max_hot_entries()
        } else {
            self.brain_max_hot_entries.clamp(8, 80)
        };
        self.max_dirty_files_before_freeze = self.max_dirty_files_before_freeze.min(2_000);
    }

    pub fn model_for_brain(&self, session_id: &str) -> Option<&str> {
        use astmora_core::domain::HubBrainRole;
        match HubBrainRole::from_session_id(session_id)? {
            HubBrainRole::Ops => self.ops_model.as_deref(),
        }
    }

    pub fn model_for_fork_role(&self, role: astmora_core::domain::HubForkRole) -> Option<&str> {
        use astmora_core::domain::HubForkRole;
        match role {
            HubForkRole::Research => self.research_model.as_deref(),
            HubForkRole::Action => self.action_model.as_deref(),
            HubForkRole::Forge => self.forge_model.as_deref(),
            HubForkRole::General => self.dispatch_model.as_deref(),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HubAutonomyPersistedState {
    #[serde(default)]
    pub budget_day: String,
    #[serde(default)]
    pub cycles_today: usize,
    #[serde(default)]
    pub error_cycles_today: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_self_heal_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_tactical_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_reflect_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_explore_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_cycle_mode: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_cycle_status: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_cycle_summary: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_cycle_at: Option<String>,
    #[serde(default)]
    pub consecutive_error_cycles: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub backoff_until: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HubDecisionKind {
    Choice,
    Approval,
    Incident,
    Evolution,
    Autonomy,
}

impl HubDecisionKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Choice => "choice",
            Self::Approval => "approval",
            Self::Incident => "incident",
            Self::Evolution => "evolution",
            Self::Autonomy => "autonomy",
        }
    }

    pub fn parse(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "approval" => Self::Approval,
            "incident" => Self::Incident,
            "evolution" => Self::Evolution,
            "autonomy" => Self::Autonomy,
            _ => Self::Choice,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HubDecisionStatus {
    AutoResolved,
    Escalated,
    TimedOut,
}

impl HubDecisionStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::AutoResolved => "auto_resolved",
            Self::Escalated => "escalated",
            Self::TimedOut => "timed_out",
        }
    }

    pub fn parse(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "escalated" => Self::Escalated,
            "timed_out" => Self::TimedOut,
            _ => Self::AutoResolved,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct HubDecisionRecord {
    pub id: String,
    pub kind: HubDecisionKind,
    pub target_id: String,
    pub source_agent_id: String,
    pub summary: String,
    pub status: HubDecisionStatus,
    pub decision_json: Value,
    pub rationale: String,
    pub user_overridable: bool,
    pub created_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolved_at: Option<String>,
}

impl HubDecisionRecord {
    pub fn new(
        kind: HubDecisionKind,
        target_id: impl Into<String>,
        source_agent_id: impl Into<String>,
        summary: impl Into<String>,
        status: HubDecisionStatus,
        decision_json: Value,
        rationale: impl Into<String>,
        user_overridable: bool,
    ) -> Self {
        let now = Utc::now().to_rfc3339();
        Self {
            id: format!("hdec_{}", Uuid::new_v4().simple()),
            kind,
            target_id: target_id.into(),
            source_agent_id: source_agent_id.into(),
            summary: summary.into(),
            status,
            decision_json,
            rationale: rationale.into(),
            user_overridable,
            created_at: now.clone(),
            resolved_at: Some(now),
        }
    }
}

#[derive(Clone)]
pub struct HubDecisionStore {
    db: SharedSqlite,
}

impl HubDecisionStore {
    pub fn from_shared(db: SharedSqlite) -> Result<Self, DomainError> {
        let store = Self { db };
        store.init_schema()?;
        Ok(store)
    }

    pub fn open_in_memory() -> Result<Self, DomainError> {
        Self::from_shared(open_shared_in_memory()?)
    }

    pub fn shared_db(&self) -> &SharedSqlite {
        &self.db
    }

    fn init_schema(&self) -> Result<(), DomainError> {
        let conn = self
            .db
            .lock()
            .map_err(|_| DomainError::Storage("hub_decisions sqlite lock poisoned".into()))?;
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS hub_decisions (
                id TEXT PRIMARY KEY,
                kind TEXT NOT NULL,
                target_id TEXT NOT NULL,
                source_agent_id TEXT NOT NULL,
                summary TEXT NOT NULL,
                status TEXT NOT NULL,
                decision_json TEXT NOT NULL,
                rationale TEXT NOT NULL,
                user_overridable INTEGER NOT NULL DEFAULT 0,
                created_at TEXT NOT NULL,
                resolved_at TEXT
            );
            CREATE INDEX IF NOT EXISTS idx_hub_decisions_created ON hub_decisions(created_at DESC);
            CREATE INDEX IF NOT EXISTS idx_hub_decisions_kind_target ON hub_decisions(kind, target_id);",
        )
        .map_err(|e| DomainError::Storage(format!("init hub_decisions schema: {e}")))?;
        Ok(())
    }

    pub fn load_policy(config: &ConfigStore) -> HubGatekeeperPolicy {
        match config.load_internal_json::<HubGatekeeperPolicy>(INTERNAL_HUB_GATEKEEPER_KEY) {
            Ok(Some(mut policy)) => {
                policy.sanitize();
                policy
            }
            Ok(None) | Err(_) => HubGatekeeperPolicy::disabled_default(),
        }
    }

    pub fn save_policy(
        config: &ConfigStore,
        mut policy: HubGatekeeperPolicy,
    ) -> Result<HubGatekeeperPolicy, DomainError> {
        policy.sanitize();
        config.save_internal_json(
            INTERNAL_HUB_GATEKEEPER_KEY,
            "Intelligence Hub balanced gatekeeper policy",
            &policy,
        )?;
        Ok(policy)
    }

    /// Seeds the balanced policy once on server startup when no explicit preference exists yet.
    pub fn seed_balanced_if_unset(config: &ConfigStore) -> HubGatekeeperPolicy {
        match config.load_internal_json::<HubGatekeeperPolicy>(INTERNAL_HUB_GATEKEEPER_KEY) {
            Ok(Some(mut existing)) => {
                existing.sanitize();
                existing
            }
            Ok(None) => {
                let balanced = HubGatekeeperPolicy::balanced_default();
                let _ = config.save_internal_json(
                    INTERNAL_HUB_GATEKEEPER_KEY,
                    "Intelligence Hub balanced gatekeeper policy",
                    &balanced,
                );
                balanced
            }
            Err(_) => HubGatekeeperPolicy::disabled_default(),
        }
    }

    pub fn load_autonomy_policy(config: &ConfigStore) -> HubAutonomyPolicy {
        match config.load_internal_json::<HubAutonomyPolicy>(INTERNAL_HUB_AUTONOMY_KEY) {
            Ok(Some(mut policy)) => {
                policy.sanitize();
                policy
            }
            Ok(None) | Err(_) => HubAutonomyPolicy::disabled_default(),
        }
    }

    pub fn save_autonomy_policy(
        config: &ConfigStore,
        mut policy: HubAutonomyPolicy,
    ) -> Result<HubAutonomyPolicy, DomainError> {
        policy.sanitize();
        config.save_internal_json(
            INTERNAL_HUB_AUTONOMY_KEY,
            "Intelligence Hub autonomous strategic brain policy",
            &policy,
        )?;
        Ok(policy)
    }

    /// Seeds the autonomous strategic-brain policy once on real server startup when unset.
    pub fn seed_autonomy_if_unset(config: &ConfigStore) -> HubAutonomyPolicy {
        match config.load_internal_json::<HubAutonomyPolicy>(INTERNAL_HUB_AUTONOMY_KEY) {
            Ok(Some(mut existing)) => {
                existing.sanitize();
                existing
            }
            Ok(None) => {
                let autonomous = HubAutonomyPolicy::autonomous_default();
                let _ = config.save_internal_json(
                    INTERNAL_HUB_AUTONOMY_KEY,
                    "Intelligence Hub autonomous strategic brain policy",
                    &autonomous,
                );
                autonomous
            }
            Err(_) => HubAutonomyPolicy::disabled_default(),
        }
    }

    pub fn load_autonomy_state(config: &ConfigStore) -> HubAutonomyPersistedState {
        config
            .load_internal_json::<HubAutonomyPersistedState>(INTERNAL_HUB_AUTONOMY_STATE_KEY)
            .ok()
            .flatten()
            .unwrap_or_default()
    }

    pub fn record(&self, rec: &HubDecisionRecord) -> Result<(), DomainError> {
        let conn = self
            .db
            .lock()
            .map_err(|_| DomainError::Storage("hub_decisions sqlite lock poisoned".into()))?;
        let decision_raw = serde_json::to_string(&rec.decision_json)
            .map_err(|e| DomainError::Storage(format!("serialize decision_json: {e}")))?;
        conn.execute(
            "INSERT OR REPLACE INTO hub_decisions
                (id, kind, target_id, source_agent_id, summary, status, decision_json, rationale, user_overridable, created_at, resolved_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
            params![
                rec.id,
                rec.kind.as_str(),
                rec.target_id,
                rec.source_agent_id,
                rec.summary,
                rec.status.as_str(),
                decision_raw,
                rec.rationale,
                i32::from(rec.user_overridable),
                rec.created_at,
                rec.resolved_at,
            ],
        )
        .map_err(|e| DomainError::Storage(format!("insert hub_decision: {e}")))?;

        conn.execute(
            "DELETE FROM hub_decisions WHERE id NOT IN (
                SELECT id FROM hub_decisions ORDER BY created_at DESC LIMIT ?1
            )",
            params![MAX_DECISION_RECORDS as i64],
        )
        .map_err(|e| DomainError::Storage(format!("prune hub_decisions: {e}")))?;
        Ok(())
    }

    pub fn list(
        &self,
        limit: usize,
        kind: Option<&str>,
    ) -> Result<Vec<HubDecisionRecord>, DomainError> {
        let lim = limit.clamp(1, MAX_DECISION_RECORDS) as i64;
        let conn = self
            .db
            .lock()
            .map_err(|_| DomainError::Storage("hub_decisions sqlite lock poisoned".into()))?;
        let kind_filter = kind.map(str::trim).filter(|s| !s.is_empty());
        let mut out = Vec::new();
        let sql = if kind_filter.is_some() {
            "SELECT id, kind, target_id, source_agent_id, summary, status, decision_json, rationale, user_overridable, created_at, resolved_at
             FROM hub_decisions WHERE kind = ?1 ORDER BY created_at DESC LIMIT ?2"
        } else {
            "SELECT id, kind, target_id, source_agent_id, summary, status, decision_json, rationale, user_overridable, created_at, resolved_at
             FROM hub_decisions ORDER BY created_at DESC LIMIT ?1"
        };
        let mut stmt = conn
            .prepare(sql)
            .map_err(|e| DomainError::Storage(format!("prepare list hub_decisions: {e}")))?;
        let row_mapper = |r: &rusqlite::Row<'_>| -> rusqlite::Result<HubDecisionRecord> {
            let kind_raw: String = r.get(1)?;
            let status_raw: String = r.get(5)?;
            let decision_raw: String = r.get(6)?;
            let overridable: i64 = r.get(8)?;
            Ok(HubDecisionRecord {
                id: r.get(0)?,
                kind: HubDecisionKind::parse(&kind_raw),
                target_id: r.get(2)?,
                source_agent_id: r.get(3)?,
                summary: r.get(4)?,
                status: HubDecisionStatus::parse(&status_raw),
                decision_json: serde_json::from_str(&decision_raw).unwrap_or(Value::Null),
                rationale: r.get(7)?,
                user_overridable: overridable != 0,
                created_at: r.get(9)?,
                resolved_at: r.get(10)?,
            })
        };
        let rows = if let Some(k) = kind_filter {
            stmt.query_map(params![k, lim], row_mapper)
        } else {
            stmt.query_map(params![lim], row_mapper)
        }
        .map_err(|e| DomainError::Storage(format!("query hub_decisions: {e}")))?;

        for row in rows {
            out.push(row.map_err(|e| DomainError::Storage(format!("read hub_decision row: {e}")))?);
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::{HubAutonomyPolicy, INTERNAL_HUB_AUTONOMY_KEY};

    #[test]
    fn autonomy_policy_defaults_keep_long_term_auto_promotion_off() {
        // Job 2/2 ①: `auto_promote_long_term` is an owner-gated kill switch —
        // every default construction path must default to `false` so pump 4c
        // never auto-promotes `long_term` coding work without a human decision.
        assert!(!HubAutonomyPolicy::disabled_default().auto_promote_long_term);
        assert!(!HubAutonomyPolicy::autonomous_default().auto_promote_long_term);
        assert!(!HubAutonomyPolicy::default().auto_promote_long_term);
        // serde(default) must also fill `false` for legacy JSON that predates
        // the field (old persisted policy stays non-promoting after upgrade).
        let legacy: HubAutonomyPolicy =
            serde_json::from_str(r#"{"enabled": true}"#).unwrap();
        assert!(!legacy.auto_promote_long_term);
    }

    #[test]
    fn brain_max_hot_entries_default_is_narrowed_to_12() {
        // Job 2/2 ②: the `brain-ops` hot-entry sliding window default is
        // narrowed 24 -> 12 to keep the resident ops brain context tight.
        assert_eq!(HubAutonomyPolicy::disabled_default().brain_max_hot_entries, 12);
        assert_eq!(HubAutonomyPolicy::autonomous_default().brain_max_hot_entries, 12);
        let legacy: HubAutonomyPolicy =
            serde_json::from_str(r#"{"enabled": true}"#).unwrap();
        assert_eq!(legacy.brain_max_hot_entries, 12);
    }

    #[test]
    fn autonomy_policy_json_roundtrip_preserves_promotion_flag_and_hot_entries() {
        let mut policy = HubAutonomyPolicy::autonomous_default();
        policy.auto_promote_long_term = true;
        policy.brain_max_hot_entries = 8;
        let serialized = serde_json::to_string(&policy).unwrap();
        let parsed: HubAutonomyPolicy = serde_json::from_str(&serialized).unwrap();
        assert!(parsed.auto_promote_long_term);
        assert_eq!(parsed.brain_max_hot_entries, 8);
        // The policy key remains stable so persisted configs keep resolving.
        assert_eq!(INTERNAL_HUB_AUTONOMY_KEY, "hub_autonomy_policy");
    }
}
