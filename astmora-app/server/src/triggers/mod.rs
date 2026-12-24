//! Unified Trigger Center (`triggers` + `trigger_runs`) for Astmora Server.
//!
//! Unifies two trigger sources:
//! - `schedule` (5-field `+08:00` cron, fixed interval, or one-shot `run_at`)
//! - `external` (self-authenticated inbound HTTP webhook `/api/triggers/hook/{id_or_slug}`)
//!
//! And three target actions:
//! - `agent_message` (send templated message to an Agent in `main`, `background`, or `job_queue`)
//! - `system_method` (invoke a whitelisted platform capability from `SystemMethodRegistry`)
//! - `script` (execute an inline or workspace script bounded by `SecurityPolicy` and Vault redaction)

pub mod engine;
pub mod methods;

use std::collections::BTreeMap;

use chrono::{DateTime, Duration, Utc};
use rusqlite::{params, OptionalExtension, Row};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use uuid::Uuid;

use astmora_core::domain::{
    cron::{default_tz, next_after, normalize_cron, parse_cron},
    parse_run_at, SharedSqlite,
};

pub use engine::{
    ExternalWebhookOutcome, TriggerEngine, TriggerFireOutcome, TriggerSummaryStats,
    UnifiedTriggersOverview,
};
pub use methods::{
    list_system_builtin_triggers, list_system_methods, SystemBuiltinTriggerInfo, SystemMethodSpec,
};

pub const MIN_INTERVAL_SECS: u64 = 30;
pub const MAX_INTERVAL_SECS: u64 = 366 * 24 * 60 * 60;
pub const DEFAULT_TIMEOUT_SECS: u64 = 60;
pub const MAX_TIMEOUT_SECS: u64 = 600;
const MAX_RUNS_PER_TRIGGER_KEEP: i64 = 200;

pub const TRIGGERS_SCHEMA_SQL: &str = r#"
CREATE TABLE IF NOT EXISTS triggers (
    id                  TEXT PRIMARY KEY,
    name                TEXT NOT NULL,
    description         TEXT NOT NULL DEFAULT '',
    enabled             INTEGER NOT NULL DEFAULT 1,
    source_kind         TEXT NOT NULL,
    source_config_json  TEXT NOT NULL DEFAULT '{}',
    action_kind         TEXT NOT NULL,
    action_config_json  TEXT NOT NULL DEFAULT '{}',
    concurrency_policy  TEXT NOT NULL DEFAULT 'skip',
    timeout_secs        INTEGER NOT NULL DEFAULT 60,
    notify_on_failure   INTEGER NOT NULL DEFAULT 1,
    created_by          TEXT NOT NULL DEFAULT 'user',
    external_slug       TEXT,
    external_secret     TEXT NOT NULL DEFAULT '',
    next_fire_at        TEXT,
    next_fire_at_ms     INTEGER,
    last_fired_at       TEXT,
    last_status         TEXT NOT NULL DEFAULT '',
    last_error          TEXT NOT NULL DEFAULT '',
    fire_count          INTEGER NOT NULL DEFAULT 0,
    created_at          TEXT NOT NULL,
    updated_at          TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_triggers_due
    ON triggers (source_kind, enabled, next_fire_at_ms ASC);

CREATE UNIQUE INDEX IF NOT EXISTS idx_triggers_external_slug
    ON triggers (external_slug)
    WHERE external_slug IS NOT NULL AND external_slug != '';

CREATE TABLE IF NOT EXISTS trigger_runs (
    id                  TEXT PRIMARY KEY,
    trigger_id          TEXT NOT NULL,
    trigger_name        TEXT NOT NULL DEFAULT '',
    fired_by            TEXT NOT NULL,
    status              TEXT NOT NULL,
    input_summary       TEXT NOT NULL DEFAULT '',
    output_summary      TEXT NOT NULL DEFAULT '',
    detail_json         TEXT NOT NULL DEFAULT '{}',
    error               TEXT NOT NULL DEFAULT '',
    duration_ms         INTEGER NOT NULL DEFAULT 0,
    started_at          TEXT NOT NULL,
    finished_at         TEXT
);

CREATE INDEX IF NOT EXISTS idx_trigger_runs_trigger_started
    ON trigger_runs (trigger_id, started_at DESC);

CREATE INDEX IF NOT EXISTS idx_trigger_runs_started
    ON trigger_runs (started_at DESC);
"#;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TriggerSourceKind {
    Schedule,
    External,
}

impl TriggerSourceKind {
    pub fn parse(raw: &str) -> Result<Self, String> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "schedule" | "scheduled" | "timer" | "cron" => Ok(Self::Schedule),
            "external" | "webhook" | "http" => Ok(Self::External),
            other => Err(format!(
                "invalid source_kind '{other}' (expected 'schedule' or 'external')"
            )),
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Schedule => "schedule",
            Self::External => "external",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ScheduleMode {
    #[default]
    Cron,
    Interval,
    Once,
}

impl ScheduleMode {
    pub fn parse(raw: &str) -> Result<Self, String> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "" | "cron" => Ok(Self::Cron),
            "interval" | "every" => Ok(Self::Interval),
            "once" | "run_at" | "delay" => Ok(Self::Once),
            other => Err(format!(
                "invalid schedule mode '{other}' (expected 'cron', 'interval', or 'once')"
            )),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TriggerActionKind {
    AgentMessage,
    SystemMethod,
    Script,
}

impl TriggerActionKind {
    pub fn parse(raw: &str) -> Result<Self, String> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "agent_message" | "agent" | "message" => Ok(Self::AgentMessage),
            "system_method" | "system" | "method" => Ok(Self::SystemMethod),
            "script" | "shell" | "command" => Ok(Self::Script),
            other => Err(format!(
                "invalid action_kind '{other}' (expected 'agent_message', 'system_method', or 'script')"
            )),
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::AgentMessage => "agent_message",
            Self::SystemMethod => "system_method",
            Self::Script => "script",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TriggerConcurrencyPolicy {
    #[default]
    Skip,
    Allow,
    Queue,
}

impl TriggerConcurrencyPolicy {
    pub fn parse(raw: &str) -> Result<Self, String> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "" | "skip" => Ok(Self::Skip),
            "allow" | "parallel" => Ok(Self::Allow),
            "queue" | "serial" => Ok(Self::Queue),
            other => Err(format!(
                "invalid concurrency_policy '{other}' (expected 'skip', 'allow', or 'queue')"
            )),
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Skip => "skip",
            Self::Allow => "allow",
            Self::Queue => "queue",
        }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct ScheduleSourceConfig {
    #[serde(default)]
    pub mode: ScheduleMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cron: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub interval_secs: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_at: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ExternalSourceConfig {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slug: Option<String>,
    /// `"secret"` (default) or `"none"` (explicitly unauthenticated).
    #[serde(default = "default_auth_mode")]
    pub auth_mode: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub filter_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub filter_equals: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dedup_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_interval_secs: Option<u64>,
    #[serde(default)]
    pub sync_response: bool,
}

impl Default for ExternalSourceConfig {
    fn default() -> Self {
        Self {
            slug: None,
            auth_mode: default_auth_mode(),
            filter_path: None,
            filter_equals: None,
            dedup_path: None,
            min_interval_secs: None,
            sync_response: false,
        }
    }
}

fn default_auth_mode() -> String {
    "secret".to_owned()
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AgentMessageActionConfig {
    pub agent_id: String,
    pub message_template: String,
    /// `"main"` | `"background"` | `"job_queue"`
    #[serde(default = "default_session_target")]
    pub session_target: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capability: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_override: Option<String>,
}

fn default_session_target() -> String {
    "main".to_owned()
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct SystemMethodActionConfig {
    pub method: String,
    #[serde(default)]
    pub params: Value,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ScriptActionConfig {
    /// `"inline"` | `"file"`
    #[serde(default = "default_script_mode")]
    pub mode: String,
    /// `"bash"` | `"sh"` | `"python3"` | `"node"` (used for `inline` mode or optional override)
    #[serde(default = "default_interpreter")]
    pub interpreter: String,
    /// Inline script body or script file path
    pub script: String,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub working_dir: Option<String>,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    #[serde(default)]
    pub credential_ids: Vec<String>,
}

fn default_script_mode() -> String {
    "inline".to_owned()
}

fn default_interpreter() -> String {
    "bash".to_owned()
}

/// Internal persisted trigger row (includes raw `external_secret` for server-side verification).
#[derive(Clone, Debug)]
pub struct TriggerRecord {
    pub id: String,
    pub name: String,
    pub description: String,
    pub enabled: bool,
    pub source_kind: TriggerSourceKind,
    pub source_config: Value,
    pub action_kind: TriggerActionKind,
    pub action_config: Value,
    pub concurrency_policy: TriggerConcurrencyPolicy,
    pub timeout_secs: u64,
    pub notify_on_failure: bool,
    pub created_by: String,
    pub external_slug: Option<String>,
    pub external_secret: String,
    pub next_fire_at: Option<DateTime<Utc>>,
    pub last_fired_at: Option<DateTime<Utc>>,
    pub last_status: String,
    pub last_error: String,
    pub fire_count: u64,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

impl TriggerRecord {
    pub fn to_view(&self) -> TriggerView {
        let hook_key = self
            .external_slug
            .as_deref()
            .filter(|s| !s.is_empty())
            .unwrap_or(&self.id);
        let webhook_path = if self.source_kind == TriggerSourceKind::External {
            Some(format!("/api/triggers/hook/{hook_key}"))
        } else {
            None
        };
        let has_secret = !self.external_secret.is_empty();
        let secret_hint = if self.external_secret.len() >= 12 {
            let prefix: String = self.external_secret.chars().take(9).collect();
            let suffix: String = self
                .external_secret
                .chars()
                .rev()
                .take(4)
                .collect::<String>()
                .chars()
                .rev()
                .collect();
            format!("{prefix}••••{suffix}")
        } else if has_secret {
            "••••••••".to_owned()
        } else {
            String::new()
        };

        TriggerView {
            id: self.id.clone(),
            name: self.name.clone(),
            description: self.description.clone(),
            enabled: self.enabled,
            source_kind: self.source_kind,
            source_config: self.source_config.clone(),
            action_kind: self.action_kind,
            action_config: self.action_config.clone(),
            concurrency_policy: self.concurrency_policy,
            timeout_secs: self.timeout_secs,
            notify_on_failure: self.notify_on_failure,
            created_by: self.created_by.clone(),
            external_slug: self.external_slug.clone(),
            webhook_path,
            has_secret,
            secret_hint,
            next_fire_at: self.next_fire_at.map(|t| t.to_rfc3339()),
            last_fired_at: self.last_fired_at.map(|t| t.to_rfc3339()),
            last_status: self.last_status.clone(),
            last_error: self.last_error.clone(),
            fire_count: self.fire_count,
            created_at: self.created_at.to_rfc3339(),
            updated_at: self.updated_at.to_rfc3339(),
        }
    }
}

/// Public API view of a trigger (never exposes raw `external_secret`).
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TriggerView {
    pub id: String,
    pub name: String,
    pub description: String,
    pub enabled: bool,
    pub source_kind: TriggerSourceKind,
    pub source_config: Value,
    pub action_kind: TriggerActionKind,
    pub action_config: Value,
    pub concurrency_policy: TriggerConcurrencyPolicy,
    pub timeout_secs: u64,
    pub notify_on_failure: bool,
    pub created_by: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub external_slug: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub webhook_path: Option<String>,
    pub has_secret: bool,
    pub secret_hint: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next_fire_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_fired_at: Option<String>,
    pub last_status: String,
    pub last_error: String,
    pub fire_count: u64,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TriggerRunRecord {
    pub id: String,
    pub trigger_id: String,
    pub trigger_name: String,
    pub fired_by: String,
    pub status: String,
    pub input_summary: String,
    pub output_summary: String,
    pub detail: Value,
    pub error: String,
    pub duration_ms: i64,
    pub started_at: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub finished_at: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct CreateTriggerInput {
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default = "default_true")]
    pub enabled: bool,
    pub source_kind: TriggerSourceKind,
    #[serde(default)]
    pub source_config: Value,
    pub action_kind: TriggerActionKind,
    #[serde(default)]
    pub action_config: Value,
    #[serde(default)]
    pub concurrency_policy: Option<TriggerConcurrencyPolicy>,
    #[serde(default)]
    pub timeout_secs: Option<u64>,
    #[serde(default)]
    pub notify_on_failure: Option<bool>,
    #[serde(default)]
    pub created_by: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct UpdateTriggerInput {
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub enabled: Option<bool>,
    #[serde(default)]
    pub source_kind: Option<TriggerSourceKind>,
    #[serde(default)]
    pub source_config: Option<Value>,
    #[serde(default)]
    pub action_kind: Option<TriggerActionKind>,
    #[serde(default)]
    pub action_config: Option<Value>,
    #[serde(default)]
    pub concurrency_policy: Option<TriggerConcurrencyPolicy>,
    #[serde(default)]
    pub timeout_secs: Option<u64>,
    #[serde(default)]
    pub notify_on_failure: Option<bool>,
}

fn default_true() -> bool {
    true
}

pub fn generate_trigger_secret() -> String {
    format!(
        "ast_trig_{}{}",
        Uuid::new_v4().simple(),
        Uuid::new_v4().simple()
    )
}

pub fn normalize_slug(raw: Option<&str>) -> Result<Option<String>, String> {
    let Some(s) = raw.map(str::trim).filter(|v| !v.is_empty()) else {
        return Ok(None);
    };
    if s.len() > 64 {
        return Err("external slug must be at most 64 characters".into());
    }
    if !s
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        return Err("external slug may only contain ASCII letters, digits, '-' and '_'".into());
    }
    Ok(Some(s.to_ascii_lowercase()))
}

pub fn validate_and_normalize_source(
    kind: TriggerSourceKind,
    raw: &Value,
    enabled: bool,
    now: DateTime<Utc>,
) -> Result<(Value, Option<String>, Option<DateTime<Utc>>), String> {
    match kind {
        TriggerSourceKind::Schedule => {
            let mut cfg: ScheduleSourceConfig = serde_json::from_value(raw.clone())
                .map_err(|e| format!("invalid schedule source_config: {e}"))?;
            let next_fire = match cfg.mode {
                ScheduleMode::Cron => {
                    let expr = cfg
                        .cron
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .ok_or_else(|| "cron mode requires non-empty `cron` expression".to_owned())?;
                    let norm = normalize_cron(expr).map_err(|e| e.to_string())?;
                    let parsed = parse_cron(&norm).map_err(|e| e.to_string())?;
                    cfg.cron = Some(norm);
                    cfg.interval_secs = None;
                    cfg.run_at = None;
                    if enabled {
                        let next = next_after(&parsed, now).ok_or_else(|| {
                            "cron expression has no future fire time within 2 years".to_owned()
                        })?;
                        Some(next)
                    } else {
                        None
                    }
                }
                ScheduleMode::Interval => {
                    let secs = cfg
                        .interval_secs
                        .ok_or_else(|| "interval mode requires `interval_secs`".to_owned())?;
                    if secs < MIN_INTERVAL_SECS || secs > MAX_INTERVAL_SECS {
                        return Err(format!(
                            "interval_secs must be between {MIN_INTERVAL_SECS} and {MAX_INTERVAL_SECS}"
                        ));
                    }
                    cfg.cron = None;
                    cfg.run_at = None;
                    if enabled {
                        Some(now + Duration::seconds(secs as i64))
                    } else {
                        None
                    }
                }
                ScheduleMode::Once => {
                    let run_at_raw = cfg
                        .run_at
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .ok_or_else(|| "once mode requires `run_at` timestamp".to_owned())?;
                    let dt = parse_run_at(run_at_raw).map_err(|e| e.to_string())?;
                    cfg.run_at = Some(dt.to_rfc3339());
                    cfg.cron = None;
                    cfg.interval_secs = None;
                    if enabled {
                        Some(dt)
                    } else {
                        None
                    }
                }
            };
            let normalized_val = serde_json::to_value(cfg).map_err(|e| e.to_string())?;
            Ok((normalized_val, None, next_fire))
        }
        TriggerSourceKind::External => {
            let mut cfg: ExternalSourceConfig = if raw.is_null()
                || raw.as_object().is_some_and(|m| m.is_empty())
            {
                ExternalSourceConfig::default()
            } else {
                serde_json::from_value(raw.clone())
                    .map_err(|e| format!("invalid external source_config: {e}"))?
            };
            let slug = normalize_slug(cfg.slug.as_deref())?;
            cfg.slug = slug.clone();
            let auth_mode = cfg.auth_mode.trim().to_ascii_lowercase();
            cfg.auth_mode = match auth_mode.as_str() {
                "" | "secret" => "secret".to_owned(),
                "none" => "none".to_owned(),
                other => {
                    return Err(format!(
                        "invalid external auth_mode '{other}' (expected 'secret' or 'none')"
                    ));
                }
            };
            cfg.filter_path = cfg
                .filter_path
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned);
            cfg.filter_equals = cfg
                .filter_equals
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned);
            cfg.dedup_path = cfg
                .dedup_path
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned);
            let normalized_val = serde_json::to_value(cfg).map_err(|e| e.to_string())?;
            Ok((normalized_val, slug, None))
        }
    }
}

pub fn validate_and_normalize_action(kind: TriggerActionKind, raw: &Value) -> Result<Value, String> {
    match kind {
        TriggerActionKind::AgentMessage => {
            let mut cfg: AgentMessageActionConfig = serde_json::from_value(raw.clone())
                .map_err(|e| format!("invalid agent_message action_config: {e}"))?;
            cfg.agent_id = cfg.agent_id.trim().to_owned();
            if cfg.agent_id.is_empty() {
                return Err("agent_message requires non-empty `agent_id`".into());
            }
            if cfg.message_template.trim().is_empty() {
                return Err("agent_message requires non-empty `message_template`".into());
            }
            let target = cfg.session_target.trim().to_ascii_lowercase();
            cfg.session_target = match target.as_str() {
                "" | "main" => "main".to_owned(),
                "background" | "bg" => "background".to_owned(),
                "job_queue" | "queue" => "job_queue".to_owned(),
                other => {
                    return Err(format!(
                        "invalid session_target '{other}' (expected 'main', 'background', or 'job_queue')"
                    ));
                }
            };
            cfg.capability = cfg
                .capability
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned);
            cfg.model_override = cfg
                .model_override
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned);
            serde_json::to_value(cfg).map_err(|e| e.to_string())
        }
        TriggerActionKind::SystemMethod => {
            let mut cfg: SystemMethodActionConfig = serde_json::from_value(raw.clone())
                .map_err(|e| format!("invalid system_method action_config: {e}"))?;
            cfg.method = cfg.method.trim().to_owned();
            if cfg.method.is_empty() {
                return Err("system_method requires non-empty `method`".into());
            }
            if !methods::is_known_system_method(&cfg.method) {
                return Err(format!(
                    "unknown system method '{}' (check /api/triggers/methods)",
                    cfg.method
                ));
            }
            if cfg.params.is_null() {
                cfg.params = json!({});
            }
            serde_json::to_value(cfg).map_err(|e| e.to_string())
        }
        TriggerActionKind::Script => {
            let mut cfg: ScriptActionConfig = serde_json::from_value(raw.clone())
                .map_err(|e| format!("invalid script action_config: {e}"))?;
            let mode = cfg.mode.trim().to_ascii_lowercase();
            cfg.mode = match mode.as_str() {
                "" | "inline" => "inline".to_owned(),
                "file" => "file".to_owned(),
                other => {
                    return Err(format!(
                        "invalid script mode '{other}' (expected 'inline' or 'file')"
                    ));
                }
            };
            let interp = cfg.interpreter.trim().to_owned();
            cfg.interpreter = if interp.is_empty() {
                "bash".to_owned()
            } else {
                interp
            };
            if cfg.script.trim().is_empty() {
                return Err("script action requires non-empty `script`".into());
            }
            cfg.working_dir = cfg
                .working_dir
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned);
            cfg.credential_ids = cfg
                .credential_ids
                .into_iter()
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty())
                .collect();
            serde_json::to_value(cfg).map_err(|e| e.to_string())
        }
    }
}

/// Preview the next `count` fire times of a 5-field `+08:00` cron expression.
pub fn preview_cron_fires(expr: &str, count: usize) -> Result<Vec<Value>, String> {
    let norm = normalize_cron(expr).map_err(|e| e.to_string())?;
    let parsed = parse_cron(&norm).map_err(|e| e.to_string())?;
    let tz = default_tz();
    let count = count.clamp(1, 20);
    let mut cursor = Utc::now();
    let mut out = Vec::with_capacity(count);
    for _ in 0..count {
        let Some(next) = next_after(&parsed, cursor) else {
            break;
        };
        let local = next.with_timezone(&tz);
        out.push(json!({
            "utc": next.to_rfc3339(),
            "local": local.format("%Y-%m-%d %H:%M (%a)").to_string(),
        }));
        cursor = next;
    }
    Ok(out)
}

#[derive(Clone)]
pub struct TriggerStore {
    db: SharedSqlite,
}

impl TriggerStore {
    pub fn open(db: SharedSqlite) -> Result<Self, String> {
        {
            let conn = db
                .lock()
                .map_err(|_| "triggers sqlite mutex poisoned".to_owned())?;
            conn.execute_batch(TRIGGERS_SCHEMA_SQL)
                .map_err(|e| format!("init triggers schema: {e}"))?;
        }
        Ok(Self { db })
    }

    pub fn create(&self, input: CreateTriggerInput) -> Result<(TriggerRecord, Option<String>), String> {
        let name = input.name.trim().to_owned();
        if name.is_empty() {
            return Err("trigger name cannot be empty".into());
        }
        if name.chars().count() > 120 {
            return Err("trigger name must be at most 120 characters".into());
        }
        let now = Utc::now();
        let (source_config, slug, next_fire_at) =
            validate_and_normalize_source(input.source_kind, &input.source_config, input.enabled, now)?;
        let action_config = validate_and_normalize_action(input.action_kind, &input.action_config)?;
        let concurrency_policy = input.concurrency_policy.unwrap_or_default();
        let timeout_secs = input
            .timeout_secs
            .unwrap_or(DEFAULT_TIMEOUT_SECS)
            .clamp(1, MAX_TIMEOUT_SECS);
        let notify_on_failure = input.notify_on_failure.unwrap_or(true);
        let created_by = input
            .created_by
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("user")
            .to_owned();

        let id = format!("trg_{}", &Uuid::new_v4().simple().to_string()[..12]);
        let generated_secret = if input.source_kind == TriggerSourceKind::External {
            let auth_mode = source_config
                .get("auth_mode")
                .and_then(Value::as_str)
                .unwrap_or("secret");
            if auth_mode == "secret" {
                Some(generate_trigger_secret())
            } else {
                None
            }
        } else {
            None
        };
        let secret_val = generated_secret.clone().unwrap_or_default();

        let rec = TriggerRecord {
            id: id.clone(),
            name,
            description: input.description.trim().to_owned(),
            enabled: input.enabled,
            source_kind: input.source_kind,
            source_config,
            action_kind: input.action_kind,
            action_config,
            concurrency_policy,
            timeout_secs,
            notify_on_failure,
            created_by,
            external_slug: slug,
            external_secret: secret_val,
            next_fire_at,
            last_fired_at: None,
            last_status: String::new(),
            last_error: String::new(),
            fire_count: 0,
            created_at: now,
            updated_at: now,
        };

        let conn = self
            .db
            .lock()
            .map_err(|_| "triggers sqlite mutex poisoned".to_owned())?;
        conn.execute(
            "INSERT INTO triggers (
                id, name, description, enabled, source_kind, source_config_json,
                action_kind, action_config_json, concurrency_policy, timeout_secs,
                notify_on_failure, created_by, external_slug, external_secret,
                next_fire_at, next_fire_at_ms, last_fired_at, last_status, last_error,
                fire_count, created_at, updated_at
            ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, NULL, '', '', 0, ?17, ?18)",
            params![
                rec.id,
                rec.name,
                rec.description,
                if rec.enabled { 1 } else { 0 },
                rec.source_kind.as_str(),
                rec.source_config.to_string(),
                rec.action_kind.as_str(),
                rec.action_config.to_string(),
                rec.concurrency_policy.as_str(),
                rec.timeout_secs as i64,
                if rec.notify_on_failure { 1 } else { 0 },
                rec.created_by,
                rec.external_slug,
                rec.external_secret,
                rec.next_fire_at.map(|t| t.to_rfc3339()),
                rec.next_fire_at.map(|t| t.timestamp_millis()),
                rec.created_at.to_rfc3339(),
                rec.updated_at.to_rfc3339(),
            ],
        )
        .map_err(|e| format!("insert trigger: {e}"))?;

        Ok((rec, generated_secret))
    }

    pub fn get(&self, id: &str) -> Result<Option<TriggerRecord>, String> {
        let conn = self
            .db
            .lock()
            .map_err(|_| "triggers sqlite mutex poisoned".to_owned())?;
        conn.query_row(
            "SELECT * FROM triggers WHERE id = ?1",
            params![id.trim()],
            row_to_trigger,
        )
        .optional()
        .map_err(|e| format!("get trigger: {e}"))
    }

    pub fn get_by_id_or_slug(&self, key: &str) -> Result<Option<TriggerRecord>, String> {
        let clean = key.trim();
        let lower = clean.to_ascii_lowercase();
        let conn = self
            .db
            .lock()
            .map_err(|_| "triggers sqlite mutex poisoned".to_owned())?;
        conn.query_row(
            "SELECT * FROM triggers WHERE id = ?1 OR external_slug = ?2",
            params![clean, lower],
            row_to_trigger,
        )
        .optional()
        .map_err(|e| format!("lookup trigger by id/slug: {e}"))
    }

    pub fn list(&self) -> Result<Vec<TriggerRecord>, String> {
        let conn = self
            .db
            .lock()
            .map_err(|_| "triggers sqlite mutex poisoned".to_owned())?;
        let mut stmt = conn
            .prepare("SELECT * FROM triggers ORDER BY created_at DESC")
            .map_err(|e| format!("prepare list triggers: {e}"))?;
        let rows = stmt
            .query_map([], row_to_trigger)
            .map_err(|e| format!("query list triggers: {e}"))?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row.map_err(|e| format!("decode trigger row: {e}"))?);
        }
        Ok(out)
    }

    pub fn update(&self, id: &str, patch: UpdateTriggerInput) -> Result<TriggerRecord, String> {
        let existing = self
            .get(id)?
            .ok_or_else(|| format!("trigger '{id}' not found"))?;
        let now = Utc::now();

        let name = patch
            .name
            .as_deref()
            .map(str::trim)
            .map(ToOwned::to_owned)
            .unwrap_or(existing.name);
        if name.is_empty() {
            return Err("trigger name cannot be empty".into());
        }
        let description = patch
            .description
            .as_deref()
            .map(str::trim)
            .map(ToOwned::to_owned)
            .unwrap_or(existing.description);
        let enabled = patch.enabled.unwrap_or(existing.enabled);
        let source_kind = patch.source_kind.unwrap_or(existing.source_kind);
        let raw_source = patch.source_config.unwrap_or(existing.source_config);
        let (source_config, slug, next_fire_at) =
            validate_and_normalize_source(source_kind, &raw_source, enabled, now)?;

        let action_kind = patch.action_kind.unwrap_or(existing.action_kind);
        let raw_action = patch.action_config.unwrap_or(existing.action_config);
        let action_config = validate_and_normalize_action(action_kind, &raw_action)?;

        let concurrency_policy = patch
            .concurrency_policy
            .unwrap_or(existing.concurrency_policy);
        let timeout_secs = patch
            .timeout_secs
            .unwrap_or(existing.timeout_secs)
            .clamp(1, MAX_TIMEOUT_SECS);
        let notify_on_failure = patch
            .notify_on_failure
            .unwrap_or(existing.notify_on_failure);

        let external_secret = if source_kind == TriggerSourceKind::External {
            let auth_mode = source_config
                .get("auth_mode")
                .and_then(Value::as_str)
                .unwrap_or("secret");
            if auth_mode == "secret" {
                if existing.external_secret.is_empty() {
                    generate_trigger_secret()
                } else {
                    existing.external_secret
                }
            } else {
                String::new()
            }
        } else {
            String::new()
        };

        let conn = self
            .db
            .lock()
            .map_err(|_| "triggers sqlite mutex poisoned".to_owned())?;
        conn.execute(
            "UPDATE triggers SET
                name = ?1,
                description = ?2,
                enabled = ?3,
                source_kind = ?4,
                source_config_json = ?5,
                action_kind = ?6,
                action_config_json = ?7,
                concurrency_policy = ?8,
                timeout_secs = ?9,
                notify_on_failure = ?10,
                external_slug = ?11,
                external_secret = ?12,
                next_fire_at = ?13,
                next_fire_at_ms = ?14,
                updated_at = ?15
             WHERE id = ?16",
            params![
                name,
                description,
                if enabled { 1 } else { 0 },
                source_kind.as_str(),
                source_config.to_string(),
                action_kind.as_str(),
                action_config.to_string(),
                concurrency_policy.as_str(),
                timeout_secs as i64,
                if notify_on_failure { 1 } else { 0 },
                slug,
                external_secret,
                next_fire_at.map(|t| t.to_rfc3339()),
                next_fire_at.map(|t| t.timestamp_millis()),
                now.to_rfc3339(),
                existing.id,
            ],
        )
        .map_err(|e| format!("update trigger: {e}"))?;
        drop(conn);

        self.get(&existing.id)?
            .ok_or_else(|| "trigger disappeared after update".into())
    }

    pub fn set_enabled(&self, id: &str, enabled: bool) -> Result<TriggerRecord, String> {
        self.update(
            id,
            UpdateTriggerInput {
                enabled: Some(enabled),
                ..Default::default()
            },
        )
    }

    pub fn rotate_secret(&self, id: &str) -> Result<(TriggerRecord, String), String> {
        let existing = self
            .get(id)?
            .ok_or_else(|| format!("trigger '{id}' not found"))?;
        if existing.source_kind != TriggerSourceKind::External {
            return Err("only external triggers have a webhook secret".into());
        }
        let new_secret = generate_trigger_secret();
        let now = Utc::now().to_rfc3339();
        {
            let conn = self
                .db
                .lock()
                .map_err(|_| "triggers sqlite mutex poisoned".to_owned())?;
            conn.execute(
                "UPDATE triggers SET external_secret = ?1, updated_at = ?2 WHERE id = ?3",
                params![new_secret, now, existing.id],
            )
            .map_err(|e| format!("rotate trigger secret: {e}"))?;
        }
        let updated = self
            .get(&existing.id)?
            .ok_or_else(|| "trigger disappeared after rotate".to_owned())?;
        Ok((updated, new_secret))
    }

    pub fn delete(&self, id: &str) -> Result<bool, String> {
        let conn = self
            .db
            .lock()
            .map_err(|_| "triggers sqlite mutex poisoned".to_owned())?;
        let changed = conn
            .execute("DELETE FROM triggers WHERE id = ?1", params![id.trim()])
            .map_err(|e| format!("delete trigger: {e}"))?;
        let _ = conn.execute(
            "DELETE FROM trigger_runs WHERE trigger_id = ?1",
            params![id.trim()],
        );
        Ok(changed > 0)
    }

    /// Atomically claim all enabled `schedule` triggers due at or before `now` and advance
    /// their `next_fire_at` (or disable them for `once` triggers).
    pub fn claim_due(&self, now: DateTime<Utc>) -> Result<Vec<TriggerRecord>, String> {
        let now_ms = now.timestamp_millis();
        let now_iso = now.to_rfc3339();
        let mut conn = self
            .db
            .lock()
            .map_err(|_| "triggers sqlite mutex poisoned".to_owned())?;
        let tx = conn
            .transaction()
            .map_err(|e| format!("begin claim_due tx: {e}"))?;

        let due: Vec<TriggerRecord> = {
            let mut stmt = tx
                .prepare(
                    "SELECT * FROM triggers
                     WHERE source_kind = 'schedule'
                       AND enabled = 1
                       AND next_fire_at_ms IS NOT NULL
                       AND next_fire_at_ms <= ?1
                     ORDER BY next_fire_at_ms ASC",
                )
                .map_err(|e| format!("prepare claim_due: {e}"))?;
            let rows = stmt
                .query_map(params![now_ms], row_to_trigger)
                .map_err(|e| format!("query claim_due: {e}"))?;
            let mut list = Vec::new();
            for row in rows {
                list.push(row.map_err(|e| format!("decode due trigger: {e}"))?);
            }
            list
        };

        for trig in &due {
            let cfg: ScheduleSourceConfig =
                serde_json::from_value(trig.source_config.clone()).unwrap_or_default();
            match cfg.mode {
                ScheduleMode::Once => {
                    tx.execute(
                        "UPDATE triggers
                         SET enabled = 0, next_fire_at = NULL, next_fire_at_ms = NULL, updated_at = ?1
                         WHERE id = ?2",
                        params![now_iso, trig.id],
                    )
                    .map_err(|e| format!("complete once trigger: {e}"))?;
                }
                ScheduleMode::Interval => {
                    let secs = cfg
                        .interval_secs
                        .unwrap_or(MIN_INTERVAL_SECS)
                        .clamp(MIN_INTERVAL_SECS, MAX_INTERVAL_SECS);
                    let next = now + Duration::seconds(secs as i64);
                    tx.execute(
                        "UPDATE triggers
                         SET next_fire_at = ?1, next_fire_at_ms = ?2, updated_at = ?3
                         WHERE id = ?4",
                        params![next.to_rfc3339(), next.timestamp_millis(), now_iso, trig.id],
                    )
                    .map_err(|e| format!("advance interval trigger: {e}"))?;
                }
                ScheduleMode::Cron => {
                    let next_opt = cfg
                        .cron
                        .as_deref()
                        .and_then(|expr| parse_cron(expr).ok())
                        .and_then(|parsed| next_after(&parsed, now));
                    if let Some(next) = next_opt {
                        tx.execute(
                            "UPDATE triggers
                             SET next_fire_at = ?1, next_fire_at_ms = ?2, updated_at = ?3
                             WHERE id = ?4",
                            params![next.to_rfc3339(), next.timestamp_millis(), now_iso, trig.id],
                        )
                        .map_err(|e| format!("advance cron trigger: {e}"))?;
                    } else {
                        tx.execute(
                            "UPDATE triggers
                             SET enabled = 0, next_fire_at = NULL, next_fire_at_ms = NULL,
                                 last_error = 'cron exhausted', updated_at = ?1
                             WHERE id = ?2",
                            params![now_iso, trig.id],
                        )
                        .map_err(|e| format!("disable exhausted cron trigger: {e}"))?;
                    }
                }
            }
        }

        tx.commit().map_err(|e| format!("commit claim_due: {e}"))?;
        Ok(due)
    }

    pub fn insert_run_start(
        &self,
        trigger_id: &str,
        trigger_name: &str,
        fired_by: &str,
        input_summary: &str,
    ) -> Result<TriggerRunRecord, String> {
        let id = format!("run_{}", &Uuid::new_v4().simple().to_string()[..12]);
        let started_at = Utc::now().to_rfc3339();
        let conn = self
            .db
            .lock()
            .map_err(|_| "triggers sqlite mutex poisoned".to_owned())?;
        conn.execute(
            "INSERT INTO trigger_runs (
                id, trigger_id, trigger_name, fired_by, status,
                input_summary, output_summary, detail_json, error,
                duration_ms, started_at, finished_at
            ) VALUES (?1, ?2, ?3, ?4, 'running', ?5, '', '{}', '', 0, ?6, NULL)",
            params![id, trigger_id, trigger_name, fired_by, input_summary, started_at],
        )
        .map_err(|e| format!("insert trigger_run: {e}"))?;
        Ok(TriggerRunRecord {
            id,
            trigger_id: trigger_id.to_owned(),
            trigger_name: trigger_name.to_owned(),
            fired_by: fired_by.to_owned(),
            status: "running".to_owned(),
            input_summary: input_summary.to_owned(),
            output_summary: String::new(),
            detail: json!({}),
            error: String::new(),
            duration_ms: 0,
            started_at,
            finished_at: None,
        })
    }

    pub fn finish_run(
        &self,
        run_id: &str,
        trigger_id: &str,
        status: &str,
        output_summary: &str,
        detail: &Value,
        error: &str,
        duration_ms: i64,
        increment_fire_count: bool,
    ) -> Result<TriggerRunRecord, String> {
        let finished_at = Utc::now().to_rfc3339();
        let conn = self
            .db
            .lock()
            .map_err(|_| "triggers sqlite mutex poisoned".to_owned())?;
        conn.execute(
            "UPDATE trigger_runs
             SET status = ?1, output_summary = ?2, detail_json = ?3, error = ?4,
                 duration_ms = ?5, finished_at = ?6
             WHERE id = ?7",
            params![
                status,
                output_summary,
                detail.to_string(),
                error,
                duration_ms,
                finished_at,
                run_id,
            ],
        )
        .map_err(|e| format!("finish trigger_run: {e}"))?;

        if increment_fire_count {
            let _ = conn.execute(
                "UPDATE triggers
                 SET last_fired_at = ?1,
                     last_status = ?2,
                     last_error = ?3,
                     fire_count = fire_count + 1,
                     updated_at = ?1
                 WHERE id = ?4",
                params![finished_at, status, error, trigger_id],
            );
        } else {
            let _ = conn.execute(
                "UPDATE triggers
                 SET last_status = ?1,
                     last_error = ?2,
                     updated_at = ?3
                 WHERE id = ?4",
                params![status, error, finished_at, trigger_id],
            );
        }

        // Bounded retention per trigger
        let _ = conn.execute(
            "DELETE FROM trigger_runs
             WHERE trigger_id = ?1
               AND id NOT IN (
                   SELECT id FROM trigger_runs
                   WHERE trigger_id = ?1
                   ORDER BY started_at DESC
                   LIMIT ?2
               )",
            params![trigger_id, MAX_RUNS_PER_TRIGGER_KEEP],
        );

        conn.query_row(
            "SELECT * FROM trigger_runs WHERE id = ?1",
            params![run_id],
            row_to_run,
        )
        .map_err(|e| format!("load finished trigger_run: {e}"))
    }

    pub fn list_runs(
        &self,
        trigger_id: Option<&str>,
        limit: usize,
    ) -> Result<Vec<TriggerRunRecord>, String> {
        let limit = limit.clamp(1, 200) as i64;
        let conn = self
            .db
            .lock()
            .map_err(|_| "triggers sqlite mutex poisoned".to_owned())?;
        let mut out = Vec::new();
        if let Some(tid) = trigger_id.map(str::trim).filter(|s| !s.is_empty()) {
            let mut stmt = conn
                .prepare(
                    "SELECT * FROM trigger_runs
                     WHERE trigger_id = ?1
                     ORDER BY started_at DESC
                     LIMIT ?2",
                )
                .map_err(|e| format!("prepare list_runs by trigger: {e}"))?;
            let rows = stmt
                .query_map(params![tid, limit], row_to_run)
                .map_err(|e| format!("query list_runs by trigger: {e}"))?;
            for row in rows {
                out.push(row.map_err(|e| format!("decode run row: {e}"))?);
            }
        } else {
            let mut stmt = conn
                .prepare(
                    "SELECT * FROM trigger_runs
                     ORDER BY started_at DESC
                     LIMIT ?1",
                )
                .map_err(|e| format!("prepare list_runs: {e}"))?;
            let rows = stmt
                .query_map(params![limit], row_to_run)
                .map_err(|e| format!("query list_runs: {e}"))?;
            for row in rows {
                out.push(row.map_err(|e| format!("decode run row: {e}"))?);
            }
        }
        Ok(out)
    }

    pub fn count_recent_runs_24h(&self) -> (usize, usize) {
        let since = (Utc::now() - Duration::hours(24)).to_rfc3339();
        let Ok(conn) = self.db.lock() else {
            return (0, 0);
        };
        let total: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM trigger_runs WHERE started_at >= ?1",
                params![since],
                |r| r.get(0),
            )
            .unwrap_or(0);
        let failed: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM trigger_runs WHERE started_at >= ?1 AND status = 'failed'",
                params![since],
                |r| r.get(0),
            )
            .unwrap_or(0);
        (total.max(0) as usize, failed.max(0) as usize)
    }
}

fn parse_dt_opt(raw: Option<String>) -> Option<DateTime<Utc>> {
    raw.and_then(|s| DateTime::parse_from_rfc3339(&s).ok())
        .map(|dt| dt.with_timezone(&Utc))
}

fn row_to_trigger(row: &Row<'_>) -> rusqlite::Result<TriggerRecord> {
    let source_kind_str: String = row.get("source_kind")?;
    let action_kind_str: String = row.get("action_kind")?;
    let concurrency_str: String = row.get("concurrency_policy")?;
    let source_cfg_str: String = row.get("source_config_json")?;
    let action_cfg_str: String = row.get("action_config_json")?;
    let created_str: String = row.get("created_at")?;
    let updated_str: String = row.get("updated_at")?;

    Ok(TriggerRecord {
        id: row.get("id")?,
        name: row.get("name")?,
        description: row.get("description")?,
        enabled: row.get::<_, i64>("enabled")? != 0,
        source_kind: TriggerSourceKind::parse(&source_kind_str)
            .unwrap_or(TriggerSourceKind::Schedule),
        source_config: serde_json::from_str(&source_cfg_str).unwrap_or_else(|_| json!({})),
        action_kind: TriggerActionKind::parse(&action_kind_str)
            .unwrap_or(TriggerActionKind::AgentMessage),
        action_config: serde_json::from_str(&action_cfg_str).unwrap_or_else(|_| json!({})),
        concurrency_policy: TriggerConcurrencyPolicy::parse(&concurrency_str).unwrap_or_default(),
        timeout_secs: (row.get::<_, i64>("timeout_secs")?).max(1) as u64,
        notify_on_failure: row.get::<_, i64>("notify_on_failure")? != 0,
        created_by: row.get("created_by")?,
        external_slug: row.get("external_slug")?,
        external_secret: row.get("external_secret")?,
        next_fire_at: parse_dt_opt(row.get("next_fire_at")?),
        last_fired_at: parse_dt_opt(row.get("last_fired_at")?),
        last_status: row.get("last_status")?,
        last_error: row.get("last_error")?,
        fire_count: (row.get::<_, i64>("fire_count")?).max(0) as u64,
        created_at: parse_dt_opt(Some(created_str)).unwrap_or_else(Utc::now),
        updated_at: parse_dt_opt(Some(updated_str)).unwrap_or_else(Utc::now),
    })
}

fn row_to_run(row: &Row<'_>) -> rusqlite::Result<TriggerRunRecord> {
    let detail_str: String = row.get("detail_json")?;
    Ok(TriggerRunRecord {
        id: row.get("id")?,
        trigger_id: row.get("trigger_id")?,
        trigger_name: row.get("trigger_name")?,
        fired_by: row.get("fired_by")?,
        status: row.get("status")?,
        input_summary: row.get("input_summary")?,
        output_summary: row.get("output_summary")?,
        detail: serde_json::from_str(&detail_str).unwrap_or_else(|_| json!({})),
        error: row.get("error")?,
        duration_ms: row.get("duration_ms")?,
        started_at: row.get("started_at")?,
        finished_at: row.get("finished_at")?,
    })
}
