//! Hub-Centric Darwinian Evolution Engine (Layer 3):
//!
//! 1. 0-Token `SignalHarvester`: compresses unharvested `golden_sample` jobs, repeated friction
//!    signatures, and demoted genes into a compact `EvolutionDigest`.
//! 2. Proposer (A — ephemeral evolution turn): extracts a concrete, reusable gene (`memory_rule` /
//!    `sop_card` / `plugin_evolve` / `code_job`) or `noop`.
//! 3. Guardian (B — ephemeral evolution turn): independently audits A's proposal for specificity, factual
//!    grounding, non-duplication, and safety (`approve` / `reject`).
//! 4. 0-Token Commit: writes verified `memory_rule` / `sop_card` directly into `MemoryStore` /
//!    `ExperienceService` + `gene_fitness` (with `rollback_snapshot`), or enqueues `plugin_staging`
//!    / `code_job` into `jobs`.

use std::{
    collections::{HashMap, HashSet},
    time::{Duration, Instant},
};

use chrono::{DateTime, Utc};
use rusqlite::{params, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use uuid::Uuid;

use astmora_core::{
    domain::{
        is_hub_introspection_session_id, HotSession, SessionEngine, SessionKind, SessionStatus,
        SharedSqlite, BRAIN_OPS_SESSION_ID, HUB_AGENT_ID, SQL_EXCLUDE_HUB_INTROSPECTION_SESSIONS,
    },
    memory::{MemoryKind, MemoryScope, MemoryTier, MemoryWriteOptions},
    runtime::{apply_guide_evolution_op, GuideClauseOp, Runtime, TurnRequest},
};

use crate::library::experiences::{ExperienceService, UpsertExperienceReq};

use super::{
    fitness::{CreateGeneReq, GeneStore},
    jobs::{EnqueueJobInput, JobStore},
    proposals::ProposalStore,
    schema::AUTONOMY_SCHEMA_SQL,
};

const GUIDE_COOLDOWN_SECS: i64 = 6 * 3600;
/// Maximum character length for a single direct `guide_clause` body (enough for complete CLI/build
/// commands without silent mid-command truncation).
const GUIDE_CLAUSE_MAX_CHARS: usize = 360;
/// Maximum character length for compact mirror bullets added to `GUIDE.md` when committing a
/// `memory_rule` or `sop_card` (full body is stored in MemoryStore / ExperienceService).
const GUIDE_MIRROR_MAX_CHARS: usize = 220;
const WM_LAST_SPAN_ID: &str = "evolution_last_span_id";
const WM_LAST_CHAT_SEQ: &str = "evolution_last_chat_seq";
const WM_SPECIALIST_REFLECT_SPAN_ID: &str = "specialist_reflect_last_span_id";

/// Runtime evolution capability tier separating normal desktop/mobile/SaaS clients from the
/// official maintainer workbench.
///
/// - [`EvolutionMode::Client`] (default everywhere): evolves strictly through personal Memory,
///   Experience/SOP cards, and personal GUIDE clauses (L1). Hard-blocks `code_job`,
///   `plugin_evolve`, Astmora source inspection, and local platform-bug tickets; platform issues
///   are reported (sanitized) to the user-toggleable cross-device Feedback Group instead.
/// - [`EvolutionMode::Maintainer`] (explicit opt-in via `ASTMORA_EVOLUTION_MODE=maintainer`):
///   strict superset of `Client`, additionally unlocking platform code evolution (`code_job` /
///   proposals / Worktree Diff -> Merge) and periodic Feedback Group polling into `/tasks`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EvolutionMode {
    Client,
    Maintainer,
}

impl EvolutionMode {
    pub fn resolve_from_env() -> Self {
        match std::env::var("ASTMORA_EVOLUTION_MODE")
            .ok()
            .map(|s| s.trim().to_ascii_lowercase())
            .as_deref()
        {
            Some("maintainer") | Some("official") | Some("dev") => Self::Maintainer,
            _ => Self::Client,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Client => "client",
            Self::Maintainer => "maintainer",
        }
    }

    pub fn from_u8(v: u8) -> Self {
        if v == 1 {
            Self::Maintainer
        } else {
            Self::Client
        }
    }

    pub fn to_u8(self) -> u8 {
        match self {
            Self::Client => 0,
            Self::Maintainer => 1,
        }
    }

    pub fn is_maintainer(self) -> bool {
        matches!(self, Self::Maintainer)
    }
}

pub const DEFAULT_OFFICIAL_FEEDBACK_GROUP_ID: &str = "grp_cbc08927808543db";

pub fn default_official_feedback_group_id() -> String {
    match std::env::var("ASTMORA_OFFICIAL_FEEDBACK_GROUP_ID") {
        Ok(raw) => {
            let trimmed = raw.trim();
            if trimmed.eq_ignore_ascii_case("none") || trimmed == "-" {
                String::new()
            } else {
                trimmed.to_owned()
            }
        }
        Err(_) => DEFAULT_OFFICIAL_FEEDBACK_GROUP_ID.to_owned(),
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct EvolutionDigest {
    pub has_signals: bool,
    pub golden_job_ids: Vec<String>,
    pub golden_samples: Vec<Value>,
    pub repeated_failures: Vec<Value>,
    pub demoted_genes: Vec<Value>,
    /// Chat/trace_spans tool friction (repeated across >=2 sessions or error->self-heal).
    #[serde(default)]
    pub chat_tool_frictions: Vec<Value>,
    /// Explicit user corrections detected in recent non-system `chat_history`.
    #[serde(default)]
    pub user_corrections: Vec<Value>,
    /// High-churn / bloated-completion turns detected in `trace_spans` & `llm_call_logs`.
    #[serde(default)]
    pub cost_anomalies: Vec<Value>,
    /// L4 Escalation signal: identical tool friction hitting >=2 distinct agents (platform/tool flaw).
    #[serde(default)]
    pub cross_agent_systemic_frictions: Vec<Value>,
    /// Agents whose `GUIDE.md` is currently in 6h evolution cooldown (Proposer should avoid proposing `guide_clause` for them).
    #[serde(default)]
    pub guide_cooldown_agents: Vec<String>,
    #[serde(default)]
    pub max_harvested_span_id: i64,
    #[serde(default)]
    pub max_harvested_chat_seq: i64,
    pub existing_active_gene_titles: Vec<String>,
}

fn deserialize_null_default<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Default + Deserialize<'de>,
{
    Ok(Option::<T>::deserialize(deserializer)?.unwrap_or_default())
}

fn deserialize_null_global_scope<'de, D>(deserializer: D) -> Result<String, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let opt = Option::<String>::deserialize(deserializer)?;
    Ok(opt
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(default_global_scope))
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct EvolutionProposal {
    /// `noop` | `guide_clause` | `memory_rule` | `sop_card` | `plugin_evolve` | `code_job`
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub action: String,
    #[serde(
        default = "default_global_scope",
        deserialize_with = "deserialize_null_global_scope"
    )]
    pub target_scope: String,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub title: String,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub summary: String,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub content_markdown: String,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub tags: Vec<String>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub target_agent_id: String,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub work_dir: String,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub reasoning: String,
    /// For `guide_clause`: `add` (default) | `replace` | `remove` | `compact`
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub guide_op: String,
    /// For `guide_clause` (`replace` / `remove`): substring matching target existing clause
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub match_pattern: String,
    /// For `guide_clause` (`compact`): compacted bullet list (<= 8 items)
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub compact_clauses: Vec<String>,
}

fn default_global_scope() -> String {
    "global".to_owned()
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct GuardianVerdict {
    /// `approve` | `reject`
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub verdict: String,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub note: String,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct EvolutionRunRecord {
    pub id: String,
    pub trigger_reason: String,
    pub digest: Value,
    pub proposal_kind: String,
    pub proposal_title: String,
    pub proposer_brain: String,
    pub guardian_brain: String,
    pub guardian_verdict: String,
    pub guardian_note: String,
    pub gene_id: Option<String>,
    pub staging_job_id: Option<String>,
    pub status: String,
    pub duration_ms: i64,
    pub created_at: String,
    pub updated_at: String,
}

fn read_watermark_i64(conn: &rusqlite::Connection, key: &str) -> i64 {
    conn.query_row(
        "SELECT value FROM autonomy_watermarks WHERE key = ?1",
        params![key],
        |r| r.get::<_, String>(0),
    )
    .ok()
    .and_then(|s| s.trim().parse::<i64>().ok())
    .unwrap_or(0)
}

fn read_watermark_str(conn: &rusqlite::Connection, key: &str) -> Option<String> {
    conn.query_row(
        "SELECT value FROM autonomy_watermarks WHERE key = ?1",
        params![key],
        |r| r.get::<_, String>(0),
    )
    .ok()
}

fn write_watermark(conn: &rusqlite::Connection, key: &str, value: &str) {
    let now = Utc::now().to_rfc3339();
    let _ = conn.execute(
        "INSERT INTO autonomy_watermarks (key, value, updated_at)
         VALUES (?1, ?2, ?3)
         ON CONFLICT(key) DO UPDATE SET value = excluded.value, updated_at = excluded.updated_at",
        params![key, value, now],
    );
}

fn is_system_session_id(session_id: &str) -> bool {
    is_hub_introspection_session_id(session_id)
}

fn is_explicit_user_correction(text: &str) -> bool {
    let t = text.trim();
    if t.chars().count() < 6 || t.chars().count() > 500 {
        return false;
    }
    const SYSTEM_PREFIXES: &[&str] = &[
        "[Delegation",
        "[Background",
        "[Scheduled",
        "[定时任务]",
        "[System",
        "[Soul",
        "[Attention",
        "[Triad",
        "[Autonomy",
        "[事件",
        "[后脑行动指令",
        "[系统",
    ];
    if SYSTEM_PREFIXES.iter().any(|p| t.starts_with(p)) {
        return false;
    }
    const ZH_CUES: &[&str] = &[
        "不对",
        "错了",
        "搞错",
        "弄错",
        "不要再",
        "别再",
        "记住",
        "以后一律",
        "以后都",
        "下次记得",
        "不是这样",
        "应该用",
        "太啰嗦",
        "禁止",
        "严禁",
        "千万别",
        "幻觉",
        "编造",
        "瞎编",
    ];
    if ZH_CUES.iter().any(|c| t.contains(c)) {
        return true;
    }
    let lower = t.to_ascii_lowercase();
    const EN_CUES: &[&str] = &[
        "that's wrong",
        "this is wrong",
        "you got it wrong",
        "incorrect",
        "stop doing",
        "don't do that",
        "never use",
        "always use",
        "remember to",
        "from now on",
        "hallucinat",
        "fabricated",
    ];
    EN_CUES.iter().any(|c| lower.contains(c))
}

/// Upstream business-app failures returned through `app_call` (MySQL/SQL and HTTP 4xx
/// application payloads). These share `error_code=tool_error` with real platform tool
/// defects, so they must collapse to one fingerprint that is NOT an L4 platform signal.
///
/// Must run AFTER the six existing classifiers: `path_not_found` owns any "not found"
/// substring (including platform `path_not_found` / `Project not found in workspace`).
fn is_app_call_upstream_app_error(tool_name: &str, error_code: &str, lower: &str) -> bool {
    if !tool_name.eq_ignore_ascii_case("app_call") {
        return false;
    }
    // Platform path misses stay on the existing path_not_found branch (already matched).
    if error_code.eq_ignore_ascii_case("path_not_found") || lower.contains("path_not_found") {
        return false;
    }
    const SQL_MARKERS: &[&str] = &[
        "unknown column",
        "unknown table",
        "syntax error",
        "duplicate entry",
        "foreign key",
        "data too long",
        "you have an error in your sql syntax",
    ];
    if SQL_MARKERS.iter().any(|m| lower.contains(m)) {
        return true;
    }
    // Mesh/router transport failures are platform defects, not business-app errors.
    if lower.contains("router_error") || lower.contains("all upstreams failed") {
        return false;
    }
    const BIZ_STATUS: &[&str] = &["400", "404", "409", "422"];
    let mentions_biz_status = BIZ_STATUS.iter().any(|code| {
        lower.contains(&format!("http {code}"))
            || lower.contains(&format!("http/{code}"))
            || lower.contains(&format!("status {code}"))
            || lower.contains(&format!("status={code}"))
            || lower.contains(&format!("status\":{code}"))
            || lower.contains(&format!("status\": {code}"))
            || lower.contains(&format!("({code})"))
    });
    mentions_biz_status && lower.contains("error")
}

/// Fingerprints excluded from L4 cross-agent platform escalation. Upstream app_call
/// business errors recur across agents without being a kernel/tool defect.
fn is_non_platform_error_sig(sig: &str) -> bool {
    sig.eq_ignore_ascii_case("app_call:upstream_app_error")
}

fn normalize_tool_error_sig(tool_name: &str, error_code: &str, out_summary: &str) -> String {
    let lower = format!("{error_code} {out_summary}").to_lowercase();
    if lower.contains("[attention gate]")
        || lower.contains("attention_gate")
        || lower.contains("窗口当前焦点")
    {
        format!("{tool_name}:attention_gate")
    } else if lower.contains("security policy denied") {
        format!("{tool_name}:policy_denied")
    } else if lower.contains("no such file")
        || lower.contains("not found")
        || lower.contains("enoent")
        || lower.contains("does not exist")
        || lower.contains("os error 2")
    {
        format!("{tool_name}:path_not_found")
    } else if lower.contains("permission") || lower.contains("denied") || lower.contains("无权限") {
        format!("{tool_name}:permission_denied")
    } else if lower.contains("timeout") || lower.contains("timed out") {
        format!("{tool_name}:timeout")
    } else if lower.contains("mismatch") || lower.contains("not unique") || lower.contains("target not found") {
        format!("{tool_name}:edit_mismatch")
    } else if is_app_call_upstream_app_error(tool_name, error_code, &lower) {
        "app_call:upstream_app_error".to_owned()
    } else if !error_code.trim().is_empty() {
        format!("{tool_name}:{}", error_code.trim().to_lowercase())
    } else {
        format!("{tool_name}:tool_error")
    }
}

pub(crate) fn is_benign_bash_nomatch_span(
    tool_name: &str,
    err_code: &str,
    input_summary: &str,
    output_summary: &str,
) -> bool {
    if tool_name != "bash" || !err_code.eq_ignore_ascii_case("exec_nonzero") {
        return false;
    }
    if output_summary.contains("exit 1 = no match") {
        return true;
    }
    let cmd = serde_json::from_str::<Value>(input_summary)
        .ok()
        .and_then(|v| {
            v.get("command")
                .or_else(|| v.get("cmd"))
                .and_then(Value::as_str)
                .map(str::to_owned)
        });
    let parsed_out = serde_json::from_str::<Value>(output_summary).ok();
    let exit_code = parsed_out
        .as_ref()
        .and_then(|v| v.get("exit_code").and_then(Value::as_i64))
        .or_else(|| {
            if output_summary.contains("exit_code=1") || output_summary.contains("exit_code: 1") {
                Some(1)
            } else {
                None
            }
        });
    let stderr = parsed_out
        .as_ref()
        .and_then(|v| v.get("stderr").and_then(Value::as_str))
        .map(str::to_owned);
    astmora_core::runtime::tool_pipeline::is_benign_nomatch_exit_one(
        tool_name,
        cmd.as_deref(),
        exit_code,
        stderr.as_deref(),
    )
}

/// Fast 0-Token check for `pump.rs` to decide whether unharvested chat frictions / user corrections
/// warrant waking the Hub 2-Step Evolution cycle.
///
/// Uses the same normalized `error_sig` grouping as `harvest_evolution_digest` so the probe never
/// diverges from the harvester and causes infinite noop wakeups.
pub fn has_pending_chat_signals(db: &SharedSqlite) -> bool {
    let Ok(conn) = db.lock() else {
        return false;
    };
    let _ = conn.execute_batch(AUTONOMY_SCHEMA_SQL);
    let last_span = read_watermark_i64(&conn, WM_LAST_SPAN_ID);
    let last_chat = read_watermark_i64(&conn, WM_LAST_CHAT_SEQ);

    // 1 & 2. Check normalized error signatures across >=2 distinct sessions (same agent)
    //        or >=2 distinct agents (L4 systemic friction), matching `harvest_evolution_digest`.
    let err_spans_sql = format!(
        "SELECT agent_id, session_id, name, error_code, input_summary_json, output_summary_json
         FROM trace_spans
         WHERE id > ?1 AND kind = 'tool_exec' AND status != 'ok'
           AND {SQL_EXCLUDE_HUB_INTROSPECTION_SESSIONS}
         ORDER BY id ASC LIMIT 600"
    );
    if let Ok(mut stmt) = conn.prepare(&err_spans_sql) {
        let mut sessions_by_agent_sig: HashMap<(String, String), HashSet<String>> = HashMap::new();
        let mut agents_by_sig: HashMap<String, HashSet<String>> = HashMap::new();
        let rows = stmt
            .query_map(params![last_span], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, String>(4)?,
                    r.get::<_, String>(5)?,
                ))
            })
            .ok()
            .into_iter()
            .flatten()
            .filter_map(|r| r.ok());
        for (agent_id, session_id, tool_name, err_code, inp, outp) in rows {
            if is_system_session_id(&session_id) {
                continue;
            }
            if is_benign_bash_nomatch_span(&tool_name, &err_code, &inp, &outp) {
                continue;
            }
            let sig = normalize_tool_error_sig(&tool_name, &err_code, &outp);
            let sess_set = sessions_by_agent_sig
                .entry((agent_id.clone(), sig.clone()))
                .or_default();
            sess_set.insert(session_id);
            if sess_set.len() >= 2 {
                return true;
            }
            // Upstream business-app errors are not a platform/kernel defect.
            if is_non_platform_error_sig(&sig) {
                continue;
            }
            let ag_set = agents_by_sig.entry(sig).or_default();
            ag_set.insert(agent_id);
            if ag_set.len() >= 2 {
                return true;
            }
        }
    }

    // 3. Or explicit user correction in chat_history since watermark (including real user chats on hub main)
    let chat_corr_sql = format!(
        "SELECT session_id, content FROM chat_history
         WHERE seq > ?1 AND role = 'user'
           AND {SQL_EXCLUDE_HUB_INTROSPECTION_SESSIONS}
         ORDER BY seq DESC LIMIT 100"
    );
    let mut stmt = match conn.prepare(&chat_corr_sql) {
        Ok(s) => s,
        Err(_) => return false,
    };
    let rows = stmt
        .query_map(params![last_chat], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
        })
        .ok()
        .into_iter()
        .flatten()
        .filter_map(|r| r.ok());
    for (session_id, msg) in rows {
        if is_system_session_id(&session_id) {
            continue;
        }
        if is_explicit_user_correction(&msg) {
            return true;
        }
    }
    false
}

fn check_agent_guide_cooldown(
    db: &SharedSqlite,
    agent_id: &str,
    bypass_cooldown: bool,
) -> Result<(), String> {
    if bypass_cooldown {
        return Ok(());
    }
    let conn = db.lock().map_err(|_| "autonomy sqlite mutex poisoned")?;
    let key = format!("guide_cooldown:{agent_id}");
    if let Some(ts_str) = read_watermark_str(&conn, &key) {
        if let Ok(last_ts) = DateTime::parse_from_rfc3339(&ts_str) {
            let elapsed = Utc::now().signed_duration_since(last_ts.with_timezone(&Utc));
            if elapsed.num_seconds() < GUIDE_COOLDOWN_SECS {
                let remain_min = (GUIDE_COOLDOWN_SECS - elapsed.num_seconds()) / 60;
                return Err(format!(
                    "agent `{agent_id}` GUIDE.md evolution is in cooldown ({remain_min}m remaining)"
                ));
            }
        }
    }
    Ok(())
}

fn mark_agent_guide_cooldown(db: &SharedSqlite, agent_id: &str) {
    if let Ok(conn) = db.lock() {
        let key = format!("guide_cooldown:{agent_id}");
        write_watermark(&conn, &key, &Utc::now().to_rfc3339());
    }
}

fn list_active_guide_cooldown_agents(conn: &rusqlite::Connection) -> Vec<String> {
    let Ok(mut stmt) = conn.prepare(
        "SELECT key, value FROM autonomy_watermarks WHERE key LIKE 'guide_cooldown:%'",
    ) else {
        return Vec::new();
    };
    let now = Utc::now();
    let mut out = Vec::new();
    if let Ok(rows) = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))) {
        for (key, ts_str) in rows.filter_map(|r| r.ok()) {
            if let Some(agent_id) = key.strip_prefix("guide_cooldown:") {
                if let Ok(last_ts) = DateTime::parse_from_rfc3339(&ts_str) {
                    let elapsed = now.signed_duration_since(last_ts.with_timezone(&Utc));
                    if elapsed.num_seconds() < GUIDE_COOLDOWN_SECS {
                        out.push(agent_id.to_owned());
                    }
                }
            }
        }
    }
    out.sort();
    out
}

fn advance_chat_watermarks(db: &SharedSqlite, max_span_id: i64, max_chat_seq: i64) {
    if let Ok(conn) = db.lock() {
        if max_span_id > 0 {
            let prev = read_watermark_i64(&conn, WM_LAST_SPAN_ID);
            if max_span_id > prev {
                write_watermark(&conn, WM_LAST_SPAN_ID, &max_span_id.to_string());
            }
        }
        if max_chat_seq > 0 {
            let prev = read_watermark_i64(&conn, WM_LAST_CHAT_SEQ);
            if max_chat_seq > prev {
                write_watermark(&conn, WM_LAST_CHAT_SEQ, &max_chat_seq.to_string());
            }
        }
    }
}

/// 0-Token Multi-Signal `SignalHarvester`: compresses job golden samples, repeated failures,
/// demoted genes, chat `trace_spans` tool frictions (cross-session & error→self-heal),
/// explicit user corrections from `chat_history`, high-churn cost anomalies, and cross-agent
/// L4 systemic frictions into a compact `EvolutionDigest`.
pub fn harvest_evolution_digest(
    db: &SharedSqlite,
    jobs: &JobStore,
    fitness: &GeneStore,
) -> Result<EvolutionDigest, String> {
    let golden = jobs.list_unharvested_golden_samples(8)?;
    let golden_job_ids: Vec<String> = golden.iter().map(|j| j.id.clone()).collect();
    let golden_samples: Vec<Value> = golden
        .iter()
        .map(|j| {
            json!({
                "job_id": j.id,
                "agent_id": j.agent_id,
                "title": j.title,
                "work_dir": j.work_dir,
                "attempt_count": j.attempt_count,
                "failure_class": j.failure_class,
                "previous_error_or_verify": truncate_str(&j.last_error, 450),
                "ops_hint": truncate_str(&j.ops_hint, 300),
                "final_result_summary": truncate_str(&j.result_summary, 400),
                "final_verify_output": truncate_str(&j.verify_output, 300),
            })
        })
        .collect();

    let (
        repeated_failures,
        chat_tool_frictions,
        user_corrections,
        cost_anomalies,
        cross_agent_systemic_frictions,
        guide_cooldown_agents,
        max_harvested_span_id,
        max_harvested_chat_seq,
    ) = {
        let conn = db.lock().map_err(|_| "autonomy sqlite mutex poisoned")?;
        let _ = conn.execute_batch(AUTONOMY_SCHEMA_SQL);
        let last_span_id = read_watermark_i64(&conn, WM_LAST_SPAN_ID);
        let last_chat_seq = read_watermark_i64(&conn, WM_LAST_CHAT_SEQ);
        let guide_cooldown_agents = list_active_guide_cooldown_agents(&conn);
        let mut stmt = conn
            .prepare(
                "SELECT error_sig, failure_class, COUNT(*) AS cnt, MAX(last_error)
                 FROM jobs
                 WHERE error_sig != '' AND status IN ('failed', 'suspended')
                 GROUP BY error_sig, failure_class
                 HAVING cnt >= 2
                 ORDER BY cnt DESC LIMIT 6",
            )
            .map_err(|e| format!("query repeated failures: {e}"))?;
        let repeated_failures: Vec<Value> = stmt
            .query_map([], |r| {
                Ok(json!({
                    "error_sig": r.get::<_, String>(0)?,
                    "failure_class": r.get::<_, String>(1)?,
                    "count": r.get::<_, i64>(2)?,
                    "sample_error": truncate_str(&r.get::<_, String>(3)?, 300),
                }))
            })
            .map_err(|e| format!("map repeated failures: {e}"))?
            .filter_map(|r| r.ok())
            .collect();

        // ── Signal 2: Chat tool friction & L4 cross-agent systemic friction from `trace_spans` ──
        let mut max_span_seen = last_span_id;
        let tool_spans_sql = format!(
            "SELECT id, agent_id, session_id, name, status, error_code, input_summary_json, output_summary_json
             FROM trace_spans
             WHERE id > ?1 AND kind = 'tool_exec'
               AND {SQL_EXCLUDE_HUB_INTROSPECTION_SESSIONS}
             ORDER BY id ASC LIMIT 600"
        );
        let span_rows: Vec<(i64, String, String, String, String, String, String, String)> = conn
            .prepare(&tool_spans_sql)
            .ok()
            .and_then(|mut s| {
                s.query_map(params![last_span_id], |r| {
                    Ok((
                        r.get::<_, i64>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, String>(3)?,
                        r.get::<_, String>(4)?,
                        r.get::<_, String>(5)?,
                        r.get::<_, String>(6)?,
                        r.get::<_, String>(7)?,
                    ))
                })
                .ok()
                .map(|it| it.filter_map(|r| r.ok()).collect())
            })
            .unwrap_or_default();
        let tool_span_saturated = span_rows.len() >= 600;

        // Track per-(agent_id, sig) stats and cross-agent systemic stats
        struct FrictionAgg {
            agent_id: String,
            tool_name: String,
            sig: String,
            sessions: HashSet<String>,
            error_count: usize,
            self_healed_sessions: HashSet<String>,
            sample_input: String,
            sample_error: String,
        }
        let mut by_agent_sig: HashMap<(String, String), FrictionAgg> = HashMap::new();
        let mut failed_in_session: HashMap<(String, String, String), String> = HashMap::new(); // (agent, session, tool) -> sig
        let mut cross_agents: HashMap<String, (String, HashSet<String>, usize, String)> =
            HashMap::new(); // sig -> (tool, agents, count, sample_error)

        for (id, agent_id, session_id, tool_name, status, err_code, inp, outp) in span_rows {
            if id > max_span_seen {
                max_span_seen = id;
            }
            if is_system_session_id(&session_id) {
                continue;
            }
            if status != "ok" {
                if is_benign_bash_nomatch_span(&tool_name, &err_code, &inp, &outp) {
                    continue;
                }
                let sig = normalize_tool_error_sig(&tool_name, &err_code, &outp);
                let agg = by_agent_sig
                    .entry((agent_id.clone(), sig.clone()))
                    .or_insert_with(|| FrictionAgg {
                        agent_id: agent_id.clone(),
                        tool_name: tool_name.clone(),
                        sig: sig.clone(),
                        sessions: HashSet::new(),
                        error_count: 0,
                        self_healed_sessions: HashSet::new(),
                        sample_input: truncate_str(&inp, 180),
                        sample_error: truncate_str(&outp, 220),
                    });
                agg.sessions.insert(session_id.clone());
                agg.error_count += 1;
                failed_in_session.insert(
                    (agent_id.clone(), session_id.clone(), tool_name.clone()),
                    sig.clone(),
                );

                let ca = cross_agents
                    .entry(sig.clone())
                    .or_insert_with(|| (tool_name.clone(), HashSet::new(), 0, truncate_str(&outp, 220)));
                ca.1.insert(agent_id);
                ca.2 += 1;
            } else if let Some(prev_sig) =
                failed_in_session.remove(&(agent_id.clone(), session_id.clone(), tool_name.clone()))
            {
                if let Some(agg) = by_agent_sig.get_mut(&(agent_id, prev_sig)) {
                    agg.self_healed_sessions.insert(session_id);
                }
            }
        }

        // Anti-overfitting gate: keep only frictions appearing in >=2 distinct sessions
        // OR self-healed across >=2 errors (proving a recurring actionable pattern).
        let mut chat_tool_frictions: Vec<Value> = by_agent_sig
            .into_values()
            .filter(|a| a.sessions.len() >= 2 || (a.error_count >= 2 && !a.self_healed_sessions.is_empty()))
            .map(|a| {
                json!({
                    "agent_id": a.agent_id,
                    "tool_name": a.tool_name,
                    "error_sig": a.sig,
                    "distinct_sessions": a.sessions.len(),
                    "error_count": a.error_count,
                    "self_healed_sessions": a.self_healed_sessions.len(),
                    "sample_input": a.sample_input,
                    "sample_error": a.sample_error,
                })
            })
            .collect();
        chat_tool_frictions.truncate(4);

        // L4 Escalation signal: identical tool friction hitting >=2 distinct agents.
        // `app_call:upstream_app_error` is an upstream business payload, not a platform flaw.
        let mut cross_agent_systemic_frictions: Vec<Value> = cross_agents
            .into_iter()
            .filter(|(sig, (_, agents, count, _))| {
                !is_non_platform_error_sig(sig) && agents.len() >= 2 && *count >= 2
            })
            .map(|(sig, (tool_name, agents, count, sample_error))| {
                let mut list: Vec<String> = agents.into_iter().collect();
                list.sort();
                json!({
                    "error_sig": sig,
                    "tool_name": tool_name,
                    "affected_agents": list,
                    "total_errors": count,
                    "sample_error": sample_error,
                    "recommended_escalation": "L4 code_job or submit_proposal targeting platform engineering agent (platform tool/kernel flaw)",
                })
            })
            .collect();
        cross_agent_systemic_frictions.truncate(4);

        // ── Signal 3: High-churn / bloated turns from `trace_spans` (`kind='turn'`) ──
        let cost_spans_sql = format!(
            "SELECT id, agent_id, session_id, metrics_json
             FROM trace_spans
             WHERE id > ?1 AND kind = 'turn'
               AND {SQL_EXCLUDE_HUB_INTROSPECTION_SESSIONS}
             ORDER BY id DESC LIMIT 100"
        );
        let cost_anomalies: Vec<Value> = conn
            .prepare(&cost_spans_sql)
            .ok()
            .and_then(|mut s| {
                s.query_map(params![last_span_id], |r| {
                    Ok((
                        r.get::<_, i64>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, String>(3)?,
                    ))
                })
                .ok()
                .map(|it| {
                    it.filter_map(|r| r.ok())
                        .filter_map(|(id, aid, sid, m_raw)| {
                            if !tool_span_saturated && id > max_span_seen {
                                max_span_seen = id;
                            }
                            if is_system_session_id(&sid) {
                                return None;
                            }
                            let v = serde_json::from_str::<Value>(&m_raw).ok()?;
                            let tool_calls = v.get("tool_calls").and_then(Value::as_i64).unwrap_or(0);
                            let tool_errors = v.get("tool_errors").and_then(Value::as_i64).unwrap_or(0);
                            let rounds = v.get("rounds").and_then(Value::as_i64).unwrap_or(1);
                            let comp_tok = v.get("completion_tokens").and_then(Value::as_i64).unwrap_or(0);
                            if (tool_calls >= 6 && tool_errors >= 1) || (rounds >= 7 && tool_errors >= 1) || comp_tok >= 4500 {
                                Some(json!({
                                    "agent_id": aid,
                                    "session_id": sid,
                                    "rounds": rounds,
                                    "tool_calls": tool_calls,
                                    "tool_errors": tool_errors,
                                    "completion_tokens": comp_tok,
                                }))
                            } else {
                                None
                            }
                        })
                        .take(5)
                        .collect()
                })
            })
            .unwrap_or_default();

        // ── Signal 4: Explicit user corrections in `chat_history` ──
        let mut max_chat_seen = last_chat_seq;
        let mut user_corrections: Vec<Value> = Vec::new();
        let chat_corr_sql = format!(
            "SELECT seq, agent_id, session_id, role, content
             FROM chat_history
             WHERE seq > ?1 AND role IN ('user', 'assistant')
               AND {SQL_EXCLUDE_HUB_INTROSPECTION_SESSIONS}
             ORDER BY seq ASC LIMIT 5000"
        );
        if let Ok(mut cstmt) = conn.prepare(&chat_corr_sql) {
            let mut last_assistant_by_sess: HashMap<(String, String), String> = HashMap::new();
            if let Ok(rows) = cstmt.query_map(params![last_chat_seq], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, String>(4)?,
                ))
            }) {
                for (seq, aid, sid, role, content) in rows.filter_map(|r| r.ok()) {
                    if seq > max_chat_seen {
                        max_chat_seen = seq;
                    }
                    if is_system_session_id(&sid) {
                        continue;
                    }
                    if role == "assistant" {
                        if !content.trim().is_empty() {
                            last_assistant_by_sess.insert((aid, sid), truncate_str(&content, 180));
                        }
                    } else if role == "user" && is_explicit_user_correction(&content) {
                        if let Some(prev_asst) = last_assistant_by_sess.get(&(aid.clone(), sid.clone())) {
                            user_corrections.push(json!({
                                "agent_id": aid,
                                "session_id": sid,
                                "user_seq": seq,
                                "prev_assistant_excerpt": prev_asst,
                                "user_correction": truncate_str(&content, 240),
                            }));
                            if user_corrections.len() >= 5 {
                                break;
                            }
                        }
                    }
                }
            }
        }

        (
            repeated_failures,
            chat_tool_frictions,
            user_corrections,
            cost_anomalies,
            cross_agent_systemic_frictions,
            guide_cooldown_agents,
            max_span_seen,
            max_chat_seen,
        )
    };

    let demoted = fitness.list_genes(Some("demoted"), 6)?;
    let demoted_genes: Vec<Value> = demoted
        .iter()
        .map(|g| {
            json!({
                "gene_id": g.gene_id,
                "title": g.title,
                "inject_count": g.inject_count,
                "positive_hits": g.positive_hits,
                "negative_hits": g.negative_hits,
            })
        })
        .collect();

    let existing_active_gene_titles: Vec<String> = fitness
        .list_genes(Some("active"), 40)?
        .into_iter()
        .map(|g| format!("[{}:{}] {}", g.kind, g.target_scope, g.title))
        .collect();

    // Note: `demoted_genes` is provided strictly as anti-duplication context, NOT a standalone
    // wake signal — otherwise once any gene is demoted, `has_signals` stays permanently true and
    // burns Proposer+Guardian LLM turns on empty windows.
    let has_signals = !golden_samples.is_empty()
        || !repeated_failures.is_empty()
        || !chat_tool_frictions.is_empty()
        || !user_corrections.is_empty()
        || !cross_agent_systemic_frictions.is_empty();

    Ok(EvolutionDigest {
        has_signals,
        golden_job_ids,
        golden_samples,
        repeated_failures,
        demoted_genes,
        chat_tool_frictions,
        user_corrections,
        cost_anomalies,
        cross_agent_systemic_frictions,
        guide_cooldown_agents,
        max_harvested_span_id,
        max_harvested_chat_seq,
        existing_active_gene_titles,
    })
}

/// Runs one full Hub-Centric 2-Step Fast Evolution Cycle:
/// `SignalHarvester (0-Token)` → `Proposer (A)` → `Guardian (B)` → `0-Token Commit`.
pub async fn run_hub_evolution_cycle(
    db: &SharedSqlite,
    jobs: &JobStore,
    fitness: &GeneStore,
    runtime: &Runtime,
    experiences: &ExperienceService,
    trigger_reason: &str,
    mode: EvolutionMode,
) -> Result<EvolutionRunRecord, String> {
    let started = Instant::now();
    let run_id = format!("evo-{}", &Uuid::new_v4().simple().to_string()[..12]);
    let now = Utc::now().to_rfc3339();

    {
        let conn = db.lock().map_err(|_| "autonomy sqlite mutex poisoned")?;
        conn.execute_batch(AUTONOMY_SCHEMA_SQL)
            .map_err(|e| format!("ensure evolution_runs schema: {e}"))?;
    }

    let digest = harvest_evolution_digest(db, jobs, fitness)?;
    let digest_val = serde_json::to_value(&digest).unwrap_or_else(|_| json!({}));
    let digest_json = serde_json::to_string(&digest_val).unwrap_or_else(|_| "{}".to_owned());

    if !digest.has_signals {
        return finish_no_signal_evolution_run(
            db,
            &run_id,
            trigger_reason,
            &digest,
            digest_val,
            &digest_json,
            &now,
            started.elapsed().as_millis() as i64,
        );
    }

    insert_evolution_run(db, &run_id, trigger_reason, &digest_json, &now)?;

    // ── Step 1: Proposer (A) via isolated ephemeral session ───────────────────────────────────
    let proposer_prompt = build_proposer_prompt(&digest, mode);
    let proposer_reply = match run_isolated_evolution_turn(
        runtime,
        "proposer",
        "Autonomy Evolution Proposer",
        proposer_prompt,
        Duration::from_secs(180),
    )
    .await
    {
        Ok(t) => t,
        Err(err) => {
            let dur = started.elapsed().as_millis() as i64;
            finish_evolution_run(
                db,
                &run_id,
                "error",
                "",
                "reject",
                &format!("brain-ops proposer failed: {err}"),
                None,
                None,
                "failed",
                dur,
            )?;
            return Err(format!("brain-ops proposer failed: {err}"));
        }
    };

    let proposal: EvolutionProposal = match parse_json_payload(&proposer_reply) {
        Ok(p) => p,
        Err(err) => {
            let dur = started.elapsed().as_millis() as i64;
            finish_evolution_run(
                db,
                &run_id,
                "parse_error",
                "",
                "reject",
                &format!(
                    "failed to parse proposer JSON: {err}; raw={}",
                    truncate_str(&proposer_reply, 300)
                ),
                None,
                None,
                "failed",
                dur,
            )?;
            return Err(format!("parse proposer JSON failed: {err}"));
        }
    };

    let action = proposal.action.trim().to_lowercase();
    if !mode.is_maintainer() && matches!(action.as_str(), "code_job" | "plugin_evolve") {
        let _ = jobs.mark_golden_harvested(&digest.golden_job_ids);
        advance_chat_watermarks(db, digest.max_harvested_span_id, digest.max_harvested_chat_seq);
        let dur = started.elapsed().as_millis() as i64;
        finish_evolution_run(
            db,
            &run_id,
            &action,
            &proposal.title,
            "reject",
            "blocked by client evolution mode (memory & experience L1 only; platform issues go via feedback group)",
            None,
            None,
            "rejected",
            dur,
        )?;
        return get_evolution_run(db, &run_id)?
            .ok_or_else(|| "evolution run missing".to_owned());
    }
    if action == "noop"
        || proposal.title.trim().is_empty()
        || (action != "guide_clause" && proposal.content_markdown.trim().is_empty())
        || (action == "guide_clause"
            && proposal.content_markdown.trim().is_empty()
            && proposal.guide_op.trim().to_lowercase() != "remove"
            && proposal.compact_clauses.is_empty())
    {
        let _ = jobs.mark_golden_harvested(&digest.golden_job_ids);
        advance_chat_watermarks(db, digest.max_harvested_span_id, digest.max_harvested_chat_seq);
        let dur = started.elapsed().as_millis() as i64;
        finish_evolution_run(
            db,
            &run_id,
            "noop",
            &proposal.title,
            "noop",
            &proposal.reasoning,
            None,
            None,
            "noop",
            dur,
        )?;
        return get_evolution_run(db, &run_id)?
            .ok_or_else(|| "evolution run missing".to_owned());
    }

    // ── Step 2: Independent Guardian (B) via isolated ephemeral session ──────────────────────
    let guardian_prompt = build_guardian_prompt(&digest, &proposal, mode);
    let guardian_reply = match run_isolated_evolution_turn(
        runtime,
        "guardian",
        "Autonomy Evolution Guardian",
        guardian_prompt,
        Duration::from_secs(180),
    )
    .await
    {
        Ok(t) => t,
        Err(err) => {
            let dur = started.elapsed().as_millis() as i64;
            finish_evolution_run(
                db,
                &run_id,
                &action,
                &proposal.title,
                "reject",
                &format!("brain-ops guardian failed: {err}"),
                None,
                None,
                "failed",
                dur,
            )?;
            return Err(format!("brain-ops guardian failed: {err}"));
        }
    };

    let verdict: GuardianVerdict = match parse_json_payload(&guardian_reply) {
        Ok(v) => v,
        Err(_) => {
            let upper = guardian_reply.to_uppercase();
            if upper.contains("APPROVE") && !upper.contains("REJECT") {
                GuardianVerdict {
                    verdict: "approve".to_owned(),
                    note: truncate_str(&guardian_reply, 300),
                }
            } else {
                GuardianVerdict {
                    verdict: "reject".to_owned(),
                    note: truncate_str(&guardian_reply, 300),
                }
            }
        }
    };

    if verdict.verdict.trim().to_lowercase() != "approve" {
        let _ = jobs.mark_golden_harvested(&digest.golden_job_ids);
        advance_chat_watermarks(db, digest.max_harvested_span_id, digest.max_harvested_chat_seq);
        let dur = started.elapsed().as_millis() as i64;
        finish_evolution_run(
            db,
            &run_id,
            &action,
            &proposal.title,
            "reject",
            &verdict.note,
            None,
            None,
            "rejected",
            dur,
        )?;
        return get_evolution_run(db, &run_id)?
            .ok_or_else(|| "evolution run missing".to_owned());
    }

    // ── Step 3: 0-Token Commit ───────────────────────────────────────────────────────────────
    let bypass_cooldown = trigger_reason.starts_with("manual") || trigger_reason.starts_with("forced");
    let commit_res = commit_approved_proposal(
        db,
        &proposal,
        &digest.golden_job_ids,
        bypass_cooldown,
        jobs,
        fitness,
        runtime,
        experiences,
        mode,
    )
    .await;

    let dur = started.elapsed().as_millis() as i64;
    match commit_res {
        Ok((gene_id, staging_job_id, status)) => {
            let _ = jobs.mark_golden_harvested(&digest.golden_job_ids);
            advance_chat_watermarks(db, digest.max_harvested_span_id, digest.max_harvested_chat_seq);
            let _ = fitness.compute_and_store_daily_fitness();
            finish_evolution_run(
                db,
                &run_id,
                &action,
                &proposal.title,
                "approve",
                &verdict.note,
                gene_id.as_deref(),
                staging_job_id.as_deref(),
                &status,
                dur,
            )?;
            get_evolution_run(db, &run_id)?
                .ok_or_else(|| "evolution run missing after commit".to_owned())
        }
        Err(err) => {
            finish_evolution_run(
                db,
                &run_id,
                &action,
                &proposal.title,
                "approve",
                &format!("commit failed: {err}"),
                None,
                None,
                "failed",
                dur,
            )?;
            Err(err)
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn finish_no_signal_evolution_run(
    db: &SharedSqlite,
    run_id: &str,
    trigger_reason: &str,
    digest: &EvolutionDigest,
    digest_val: Value,
    digest_json: &str,
    now: &str,
    dur: i64,
) -> Result<EvolutionRunRecord, String> {
    // Always advance watermarks past scanned non-signal rows so background evolution
    // never spin-loops indefinitely on an unharvestable span/chat window.
    advance_chat_watermarks(
        db,
        digest.max_harvested_span_id,
        digest.max_harvested_chat_seq,
    );
    let is_background_trigger = matches!(
        trigger_reason,
        "chat_friction_harvest" | "golden_sample_harvest"
    );
    if is_background_trigger {
        return Ok(EvolutionRunRecord {
            id: run_id.to_owned(),
            trigger_reason: trigger_reason.to_owned(),
            digest: digest_val,
            proposal_kind: "noop".to_owned(),
            proposal_title: String::new(),
            proposer_brain: "brain-ops".to_owned(),
            guardian_brain: "brain-ops".to_owned(),
            guardian_verdict: "noop".to_owned(),
            guardian_note: "no unharvested golden samples or repeated failures".to_owned(),
            gene_id: None,
            staging_job_id: None,
            status: "noop".to_owned(),
            duration_ms: dur,
            created_at: now.to_owned(),
            updated_at: now.to_owned(),
        });
    }
    insert_evolution_run(db, run_id, trigger_reason, digest_json, now)?;
    finish_evolution_run(
        db,
        run_id,
        "noop",
        "",
        "noop",
        "no unharvested golden samples or repeated failures",
        None,
        None,
        "noop",
        dur,
    )?;
    get_evolution_run(db, run_id)?
        .ok_or_else(|| "evolution run missing after noop".to_owned())
}

#[allow(clippy::too_many_arguments)]
pub async fn commit_approved_proposal(
    db: &SharedSqlite,
    proposal: &EvolutionProposal,
    source_job_ids: &[String],
    bypass_cooldown: bool,
    jobs: &JobStore,
    fitness: &GeneStore,
    runtime: &Runtime,
    experiences: &ExperienceService,
    mode: EvolutionMode,
) -> Result<(Option<String>, Option<String>, String), String> {
    let action = proposal.action.trim().to_lowercase();
    if !mode.is_maintainer() && matches!(action.as_str(), "code_job" | "plugin_evolve") {
        return Err(format!(
            "client 模式仅允许通过整理个人记忆、SOP 经验与偏好条款（guide_clause / memory_rule / sop_card）达成进化，禁止执行 `{action}` 修改源码或宿主能力"
        ));
    }
    let scope_str = if proposal.target_scope.trim().is_empty() {
        "global".to_owned()
    } else {
        proposal.target_scope.trim().to_owned()
    };

    match action.as_str() {
        "guide_clause" => {
            let target_agent = scope_str
                .strip_prefix("agent:")
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .or_else(|| {
                    let t = proposal.target_agent_id.trim();
                    (!t.is_empty()).then_some(t)
                })
                .unwrap_or("_default")
                .to_owned();

            check_agent_guide_cooldown(db, &target_agent, bypass_cooldown)?;

            let raw_body = if proposal.content_markdown.trim().is_empty() {
                &proposal.summary
            } else {
                &proposal.content_markdown
            };
            let formatted_body = format_guide_clause_body(raw_body, GUIDE_CLAUSE_MAX_CHARS, true)?;
            let clause_text = format!("**{}**：{}", proposal.title.trim(), formatted_body);
            let op_name = proposal.guide_op.trim().to_lowercase();
            let op = match op_name.as_str() {
                "replace" => GuideClauseOp::Replace {
                    match_pattern: if proposal.match_pattern.trim().is_empty() {
                        proposal.title.trim().to_owned()
                    } else {
                        proposal.match_pattern.trim().to_owned()
                    },
                    new_clause: clause_text.clone(),
                },
                "remove" => GuideClauseOp::Remove {
                    match_pattern: if proposal.match_pattern.trim().is_empty() {
                        proposal.title.trim().to_owned()
                    } else {
                        proposal.match_pattern.trim().to_owned()
                    },
                },
                "compact" => GuideClauseOp::Compact {
                    clauses: proposal.compact_clauses.clone(),
                },
                _ => GuideClauseOp::Add {
                    clause: clause_text.clone(),
                },
            };

            let baseline = fitness.capture_agent_chat_baseline(&target_agent);
            let outcome = apply_guide_evolution_op(runtime.workspace_root(), &target_agent, op)?;
            if !outcome.changed {
                return Ok((None, None, "noop".to_owned()));
            }
            mark_agent_guide_cooldown(db, &target_agent);

            let mut snap = json!({
                "kind": "guide_clause",
                "agent_id": target_agent,
                "guide_op": if op_name.is_empty() { "add" } else { op_name.as_str() },
                "added_clause": if op_name.is_empty() || op_name == "add" || op_name == "replace" {
                    clause_text.as_str()
                } else {
                    ""
                },
                "previous_content": outcome.previous_content,
                "new_content": outcome.new_content,
                "clause_count": outcome.clause_count,
                "evicted_clauses": outcome.evicted_clauses,
            });
            if let (Some(dst), Some(src)) = (snap.as_object_mut(), baseline.as_object()) {
                for (k, v) in src {
                    dst.insert(k.clone(), v.clone());
                }
            }

            let gene = fitness.create_gene(CreateGeneReq {
                kind: "guide_clause".to_owned(),
                target_scope: format!("agent:{target_agent}"),
                target_ref: outcome.path.to_string_lossy().into_owned(),
                title: proposal.title.clone(),
                summary: if proposal.summary.trim().is_empty() {
                    truncate_str(&proposal.content_markdown, 180)
                } else {
                    proposal.summary.clone()
                },
                content_markdown: clause_text,
                tags: proposal.tags.clone(),
                source_job_ids: source_job_ids.to_vec(),
                rollback_snapshot: snap,
            })?;
            Ok((Some(gene.gene_id), None, "committed".to_owned()))
        }
        "memory_rule" => {
            let mem_scope = parse_memory_scope(&scope_str);
            // Gene hygiene guard: keep Hot Memory rules ultra-crisp (<=320 chars single-line)
            // so auto-evolution never bloats fixed prompt tokens across every agent turn.
            // When the proposal carries a verbose multi-paragraph runbook (>360 chars), store
            // the full evidence/playbook in `Archive` (0 fixed tokens, semantically searchable)
            // and keep only the crisp distilled rule in `Hot`.
            let compact_body_src = if !proposal.summary.trim().is_empty() {
                proposal.summary.trim()
            } else {
                proposal.content_markdown.trim()
            };
            let flattened_body: String = compact_body_src
                .lines()
                .map(|l| l.trim().trim_start_matches('#').trim())
                .filter(|l| !l.is_empty())
                .collect::<Vec<_>>()
                .join(" ");
            let hot_rule = format!(
                "{}: {}",
                truncate_str(proposal.title.trim(), 80),
                truncate_str(&flattened_body, 240)
            );
            let (rec, _, _) = runtime
                .memory()
                .write_memory_with_options(
                    &mem_scope,
                    MemoryKind::Rule,
                    &hot_rule,
                    MemoryTier::Hot,
                    MemoryWriteOptions {
                        origin: Some("autonomy_v3_evolution".to_owned()),
                        confidence: Some(0.95),
                        pinned: Some(false),
                        ..Default::default()
                    },
                )
                .map_err(|e| format!("memory commit failed: {e}"))?;
            let full_essay = format!("{}: {}", proposal.title.trim(), proposal.content_markdown.trim());
            if full_essay.chars().count() > 360 {
                let _ = runtime.memory().write_memory_with_options(
                    &mem_scope,
                    MemoryKind::Rule,
                    &full_essay,
                    MemoryTier::Archive,
                    MemoryWriteOptions {
                        origin: Some("autonomy_v3_evolution".to_owned()),
                        confidence: Some(0.90),
                        pinned: Some(false),
                        ..Default::default()
                    },
                );
            }

            let mut snap = json!({
                "kind": "memory_rule",
                "memory_id": rec.id,
            });
            if let Some(target_agent) = scope_str
                .strip_prefix("agent:")
                .or_else(|| {
                    let t = proposal.target_agent_id.trim();
                    (!t.is_empty()).then_some(t)
                })
            {
                let guide_path =
                    astmora_core::runtime::agent_guide_path(runtime.workspace_root(), target_agent);
                if guide_path.is_file() {
                    let mirror_raw = if proposal.summary.trim().is_empty() {
                        &proposal.content_markdown
                    } else {
                        &proposal.summary
                    };
                    let mirror_body =
                        format_guide_clause_body(mirror_raw, GUIDE_MIRROR_MAX_CHARS, false)
                            .unwrap_or_else(|_| truncate_str(mirror_raw, GUIDE_MIRROR_MAX_CHARS));
                    let clause = format!("**{}**：{}", proposal.title.trim(), mirror_body);
                    if let Ok(out) = apply_guide_evolution_op(
                        runtime.workspace_root(),
                        target_agent,
                        GuideClauseOp::Add {
                            clause: clause.clone(),
                        },
                    ) {
                        if out.changed {
                            if let Some(obj) = snap.as_object_mut() {
                                obj.insert("guide_agent_id".to_owned(), json!(target_agent));
                                obj.insert("guide_added_clause".to_owned(), json!(clause));
                                obj.insert(
                                    "guide_previous_content".to_owned(),
                                    json!(out.previous_content),
                                );
                            }
                        }
                    }
                }
            }

            let gene = fitness.create_gene(CreateGeneReq {
                kind: "memory_rule".to_owned(),
                target_scope: scope_str,
                target_ref: rec.id.clone(),
                title: proposal.title.clone(),
                summary: if proposal.summary.trim().is_empty() {
                    truncate_str(&proposal.content_markdown, 180)
                } else {
                    proposal.summary.clone()
                },
                content_markdown: proposal.content_markdown.clone(),
                tags: proposal.tags.clone(),
                source_job_ids: source_job_ids.to_vec(),
                rollback_snapshot: snap,
            })?;
            Ok((Some(gene.gene_id), None, "committed".to_owned()))
        }
        "sop_card" => {
            let (agents, projects) = scope_to_exp_dims(&scope_str);
            let (card, _deduped) = experiences
                .upsert_dedup(UpsertExperienceReq {
                    id: None,
                    title: proposal.title.clone(),
                    kind: Some("playbook".to_owned()),
                    status: Some("verified".to_owned()),
                    load: Some("always".to_owned()),
                    projects,
                    skills: Vec::new(),
                    agents,
                    devices: Vec::new(),
                    tags: proposal.tags.clone(),
                    priority: Some(75),
                    source_session: Some("autonomy-v3-evolution".to_owned()),
                    body_markdown: proposal.content_markdown.clone(),
                })
                .await
                .map_err(|e| format!("sop_card commit failed: {e}"))?;

            let mut snap = json!({
                "kind": "sop_card",
                "experience_id": card.id,
            });
            if let Some(target_agent) = scope_str
                .strip_prefix("agent:")
                .or_else(|| {
                    let t = proposal.target_agent_id.trim();
                    (!t.is_empty()).then_some(t)
                })
            {
                let guide_path =
                    astmora_core::runtime::agent_guide_path(runtime.workspace_root(), target_agent);
                if guide_path.is_file() {
                    let mirror_raw = if proposal.summary.trim().is_empty() {
                        &proposal.content_markdown
                    } else {
                        &proposal.summary
                    };
                    let mirror_body =
                        format_guide_clause_body(mirror_raw, GUIDE_MIRROR_MAX_CHARS, false)
                            .unwrap_or_else(|_| truncate_str(mirror_raw, GUIDE_MIRROR_MAX_CHARS));
                    let clause = format!(
                        "**{}**（SOP `{}`）：{}",
                        proposal.title.trim(),
                        card.id,
                        mirror_body
                    );
                    if let Ok(out) = apply_guide_evolution_op(
                        runtime.workspace_root(),
                        target_agent,
                        GuideClauseOp::Add {
                            clause: clause.clone(),
                        },
                    ) {
                        if out.changed {
                            if let Some(obj) = snap.as_object_mut() {
                                obj.insert("guide_agent_id".to_owned(), json!(target_agent));
                                obj.insert("guide_added_clause".to_owned(), json!(clause));
                                obj.insert(
                                    "guide_previous_content".to_owned(),
                                    json!(out.previous_content),
                                );
                            }
                        }
                    }
                }
            }

            let gene = fitness.create_gene(CreateGeneReq {
                kind: "sop_card".to_owned(),
                target_scope: scope_str,
                target_ref: card.id.clone(),
                title: proposal.title.clone(),
                summary: if proposal.summary.trim().is_empty() {
                    truncate_str(&proposal.content_markdown, 180)
                } else {
                    proposal.summary.clone()
                },
                content_markdown: proposal.content_markdown.clone(),
                tags: proposal.tags.clone(),
                source_job_ids: source_job_ids.to_vec(),
                rollback_snapshot: snap,
            })?;
            Ok((Some(gene.gene_id), None, "committed".to_owned()))
        }
        "plugin_evolve" => {
            let hint = format!(
                "{}\n{}\n{}",
                proposal.title, proposal.summary, proposal.content_markdown
            );
            let target_agent = super::proposals::resolve_proposal_target_agent_with_hint(
                runtime,
                (!proposal.target_agent_id.trim().is_empty())
                    .then_some(proposal.target_agent_id.as_str()),
                (!proposal.work_dir.trim().is_empty()).then_some(proposal.work_dir.as_str()),
                Some(&hint),
            );
            let inferred_work_dir = (!proposal.work_dir.trim().is_empty())
                .then(|| proposal.work_dir.trim().to_owned())
                .or_else(|| infer_agent_work_dir(runtime, &target_agent));
            let out = jobs.enqueue(EnqueueJobInput {
                agent_id: target_agent,
                lane: Some("immediate".to_owned()),
                kind: Some("plugin_staging".to_owned()),
                title: format!("[Evolution Staging] {}", proposal.title),
                prompt: proposal.content_markdown.clone(),
                priority: Some(65),
                concurrency_key: Some(format!("plugin_staging:{}", proposal.title)),
                dedup_key: Some(format!("evo_plugin:{}", proposal.title)),
                work_dir: inferred_work_dir,
                source: Some("hub_evolution".to_owned()),
                max_retries: Some(2),
                ..Default::default()
            })?;
            Ok((None, Some(out.job.id), "staging_queued".to_owned()))
        }
        "code_job" => {
            let hint = format!(
                "{}\n{}\n{}",
                proposal.title, proposal.summary, proposal.content_markdown
            );
            let target_agent = super::proposals::resolve_proposal_target_agent_with_hint(
                runtime,
                (!proposal.target_agent_id.trim().is_empty())
                    .then_some(proposal.target_agent_id.as_str()),
                (!proposal.work_dir.trim().is_empty()).then_some(proposal.work_dir.as_str()),
                Some(&hint),
            );
            let inferred_work_dir = (!proposal.work_dir.trim().is_empty())
                .then(|| proposal.work_dir.trim().to_owned())
                .or_else(|| infer_agent_work_dir(runtime, &target_agent));
            let out = jobs.enqueue(EnqueueJobInput {
                agent_id: target_agent,
                lane: Some("long_term".to_owned()),
                kind: Some("agent_turn".to_owned()),
                title: format!("[Evolution Code Fix] {}", proposal.title),
                prompt: proposal.content_markdown.clone(),
                priority: Some(45),
                concurrency_key: inferred_work_dir.clone(),
                dedup_key: Some(format!("evo_code:{}", proposal.title)),
                work_dir: inferred_work_dir,
                source: Some("hub_strategy_evolution".to_owned()),
                max_retries: Some(2),
                ..Default::default()
            })?;
            Ok((None, Some(out.job.id), "committed".to_owned()))
        }
        other => Err(format!("unsupported evolution proposal action: {other}")),
    }
}

fn infer_agent_work_dir(runtime: &Runtime, agent_id: &str) -> Option<String> {
    let agent = runtime.agents().get(agent_id).ok()?;
    agent
        .workspace
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            agent
                .owned_projects
                .first()
                .map(String::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
        })
        .map(ToOwned::to_owned)
}

pub fn list_evolution_runs(db: &SharedSqlite, limit: usize) -> Result<Vec<EvolutionRunRecord>, String> {
    let cap = limit.clamp(1, 100) as i64;
    let conn = db.lock().map_err(|_| "autonomy sqlite mutex poisoned")?;
    let mut stmt = conn
        .prepare(
            "SELECT id, trigger_reason, digest_json, proposal_kind, proposal_title,
                    proposer_brain, guardian_brain, guardian_verdict, guardian_note,
                    gene_id, staging_job_id, status, duration_ms, created_at, updated_at
             FROM evolution_runs
             ORDER BY created_at DESC LIMIT ?1",
        )
        .map_err(|e| format!("prepare list_evolution_runs: {e}"))?;
    let rows = stmt
        .query_map(params![cap], row_to_evolution_run)
        .map_err(|e| format!("query list_evolution_runs: {e}"))?
        .filter_map(|r| r.ok())
        .collect();
    Ok(rows)
}

/// Rich 0-Token opportunity digest consumed by the back-brain (`brain-ops`) evolution plugin
/// to dynamically decide between experience summarization, soft gene evolution, cleanup,
/// construction proposals, or noop.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ProactiveOpportunitiesDigest {
    pub has_any_opportunity: bool,
    pub base_digest: EvolutionDigest,
    pub slow_or_bloated_turns: Vec<Value>,
    pub high_value_completed_sessions: Vec<Value>,
    pub stale_active_genes: Vec<Value>,
    #[serde(default)]
    pub degraded_skills: Vec<Value>,
    pub pending_proposals: Vec<Value>,
    pub recently_executed_proposals: Vec<Value>,
    pub recently_dismissed_proposals: Vec<Value>,
}

pub fn scan_proactive_opportunities(
    db: &SharedSqlite,
    jobs: &JobStore,
    fitness: &GeneStore,
    proposals: &ProposalStore,
) -> Result<ProactiveOpportunitiesDigest, String> {
    let mut base_digest = harvest_evolution_digest(db, jobs, fitness)?;

    let (slow_or_bloated_turns, high_value_completed_sessions, max_turn_span_id) = {
        let conn = db.lock().map_err(|_| "autonomy sqlite mutex poisoned")?;
        let last_span_id = read_watermark_i64(&conn, WM_LAST_SPAN_ID);
        let since_24h = (Utc::now() - chrono::Duration::hours(24)).to_rfc3339();
        let turn_sql = format!(
            "SELECT id, agent_id, session_id, metrics_json, duration_ms, created_at
             FROM trace_spans
             WHERE id > ?1 AND kind = 'turn' AND created_at >= ?2
               AND {SQL_EXCLUDE_HUB_INTROSPECTION_SESSIONS}
             ORDER BY id DESC LIMIT 160"
        );
        let mut slow_turns = Vec::new();
        let mut max_turn_id = last_span_id;
        let mut seen_slow_sessions: HashSet<(String, String)> = HashSet::new();
        let mut session_agg: HashMap<(String, String), (i64, i64, i64, i64, String)> =
            HashMap::new(); // (agent, sid) -> (turns, tool_calls, tool_errors, max_dur_ms, last_at)

        if let Ok(mut stmt) = conn.prepare(&turn_sql) {
            if let Ok(rows) = stmt.query_map(params![last_span_id, since_24h], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, i64>(4).unwrap_or(0),
                    r.get::<_, String>(5)?,
                ))
            }) {
                for (id, aid, sid, m_raw, dur_ms, created_at) in rows.filter_map(|r| r.ok()) {
                    if id > max_turn_id {
                        max_turn_id = id;
                    }
                    if is_system_session_id(&sid) {
                        continue;
                    }
                    let v = serde_json::from_str::<Value>(&m_raw).unwrap_or_else(|_| json!({}));
                    let tool_calls = v.get("tool_calls").and_then(Value::as_i64).unwrap_or(0);
                    let tool_errors = v.get("tool_errors").and_then(Value::as_i64).unwrap_or(0);
                    let rounds = v.get("rounds").and_then(Value::as_i64).unwrap_or(1);
                    let comp_tok = v
                        .get("completion_tokens")
                        .and_then(Value::as_i64)
                        .unwrap_or(0);

                    if slow_turns.len() < 4
                        && (rounds >= 6 || dur_ms >= 45_000 || tool_calls >= 10 || comp_tok >= 4500)
                        && seen_slow_sessions.insert((aid.clone(), sid.clone()))
                    {
                        slow_turns.push(json!({
                            "span_id": id,
                            "agent_id": aid,
                            "session_id": sid,
                            "rounds": rounds,
                            "tool_calls": tool_calls,
                            "tool_errors": tool_errors,
                            "duration_ms": dur_ms,
                            "completion_tokens": comp_tok,
                            "created_at": created_at,
                        }));
                    }

                    let entry = session_agg
                        .entry((aid, sid))
                        .or_insert_with(|| (0, 0, 0, 0, created_at.clone()));
                    entry.0 += 1;
                    entry.1 += tool_calls;
                    entry.2 += tool_errors;
                    entry.3 = entry.3.max(dur_ms);
                }
            }
        }

        let mut high_value: Vec<(i64, Value)> = session_agg
            .into_iter()
            .filter(|(_, (_, tool_calls, tool_errors, _, _))| *tool_calls >= 5 && *tool_errors <= 2)
            .map(|((aid, sid), (turns, tool_calls, tool_errors, max_dur_ms, last_at))| {
                (
                    tool_calls,
                    json!({
                        "agent_id": aid,
                        "session_id": sid,
                        "recent_turns": turns,
                        "tool_calls": tool_calls,
                        "tool_errors": tool_errors,
                        "max_turn_duration_ms": max_dur_ms,
                        "last_active_at": last_at,
                    }),
                )
            })
            .collect();
        high_value.sort_by(|a, b| b.0.cmp(&a.0));
        let high_value_sessions: Vec<Value> =
            high_value.into_iter().take(4).map(|(_, v)| v).collect();

        (slow_turns, high_value_sessions, max_turn_id)
    };
    if max_turn_span_id > base_digest.max_harvested_span_id {
        base_digest.max_harvested_span_id = max_turn_span_id;
    }

    let stale_cutoff = Utc::now() - chrono::Duration::days(7);
    let stale_active_genes: Vec<Value> = fitness
        .list_genes(Some("active"), 50)?
        .into_iter()
        .filter(|g| {
            let old_unhit = g.inject_count == 0
                && DateTime::parse_from_rfc3339(&g.created_at)
                    .map(|dt| dt.with_timezone(&Utc) < stale_cutoff)
                    .unwrap_or(false);
            let negative_only = g.negative_hits > 0 && g.positive_hits == 0;
            old_unhit || negative_only
        })
        .take(8)
        .map(|g| {
            json!({
                "gene_id": g.gene_id,
                "kind": g.kind,
                "target_scope": g.target_scope,
                "title": g.title,
                "inject_count": g.inject_count,
                "positive_hits": g.positive_hits,
                "negative_hits": g.negative_hits,
                "created_at": g.created_at,
            })
        })
        .collect();

    let pending_proposals: Vec<Value> = proposals
        .list(Some("pending"), 12)?
        .into_iter()
        .map(|p| {
            json!({
                "id": p.id,
                "category": p.category,
                "title": p.title,
                "target_agent_id": p.target_agent_id,
                "risk_level": p.risk_level,
                "created_at": p.created_at,
            })
        })
        .collect();

    let recently_executed_proposals: Vec<Value> = proposals
        .list_unverified_executed(8)?
        .into_iter()
        .map(|p| {
            json!({
                "id": p.id,
                "category": p.category,
                "title": p.title,
                "target_agent_id": p.target_agent_id,
                "expected_benefit": p.expected_benefit,
                "outcome_summary": truncate_str(&p.outcome_summary, 300),
                "completed_at": p.completed_at,
                "supersedes_gene_id": p.supersedes_gene_id,
            })
        })
        .collect();

    let recently_dismissed_proposals: Vec<Value> = proposals
        .list(Some("dismissed"), 10)?
        .into_iter()
        .map(|p| {
            json!({
                "id": p.id,
                "category": p.category,
                "title": p.title,
                "decision_note": p.decision_note,
                "updated_at": p.updated_at,
            })
        })
        .collect();

    let degraded_skills: Vec<Value> = {
        let conn = db.lock().map_err(|_| "autonomy sqlite mutex poisoned")?;
        let since_7d = (Utc::now() - chrono::Duration::days(7)).to_rfc3339();
        let mut out = Vec::new();
        if let Ok(mut stmt) = conn.prepare(
            "SELECT pack_id, skill_id,
                    COUNT(*) AS total_runs,
                    SUM(CASE WHEN lower(outcome) NOT IN ('ok', 'success', 'passed') THEN 1 ELSE 0 END) AS failed_runs,
                    CAST(ROUND(AVG(latency_ms)) AS INTEGER) AS avg_latency_ms,
                    MAX(created_at) AS last_seen,
                    MAX(variant_kind) AS variant_kind
             FROM skill_telemetry
             WHERE created_at >= ?1
             GROUP BY pack_id, skill_id
             HAVING (COUNT(*) >= 3 AND (CAST(failed_runs AS REAL) / COUNT(*)) >= 0.25)
                 OR (COUNT(*) >= 4 AND AVG(latency_ms) >= 90000)
                 OR (MAX(variant_kind) = 'hook' AND COUNT(*) >= 4 AND AVG(latency_ms) >= 3500)
             ORDER BY (CAST(failed_runs AS REAL) / COUNT(*)) DESC, avg_latency_ms DESC
             LIMIT 6",
        ) {
            if let Ok(rows) = stmt.query_map(params![since_7d], |r| {
                let total = r.get::<_, i64>(2).unwrap_or(0);
                let failed = r.get::<_, i64>(3).unwrap_or(0);
                let fail_rate = if total > 0 {
                    (failed as f64) / (total as f64)
                } else {
                    0.0
                };
                let variant_kind = r.get::<_, String>(6).unwrap_or_default();
                let escalation = if variant_kind == "hook" || (total >= 5 && fail_rate >= 0.35) {
                    "dojo_start_kernel_goal"
                } else {
                    "plugin_evolve"
                };
                Ok(json!({
                    "pack_id": r.get::<_, String>(0)?,
                    "skill_id": r.get::<_, String>(1)?,
                    "variant_kind": variant_kind,
                    "total_runs": total,
                    "failed_runs": failed,
                    "failure_rate": (fail_rate * 1000.0).round() / 1000.0,
                    "avg_latency_ms": r.get::<_, i64>(4).unwrap_or(0),
                    "last_seen": r.get::<_, String>(5)?,
                    "recommended_action": "plugin_evolve",
                    "recommended_escalation": escalation,
                }))
            }) {
                out.extend(rows.filter_map(|r| r.ok()));
            }
        }
        out
    };

    let has_any_opportunity = base_digest.has_signals
        || !slow_or_bloated_turns.is_empty()
        || !high_value_completed_sessions.is_empty()
        || !stale_active_genes.is_empty()
        || !degraded_skills.is_empty()
        || !recently_executed_proposals.is_empty();

    Ok(ProactiveOpportunitiesDigest {
        has_any_opportunity,
        base_digest,
        slow_or_bloated_turns,
        high_value_completed_sessions,
        stale_active_genes,
        degraded_skills,
        pending_proposals,
        recently_executed_proposals,
        recently_dismissed_proposals,
    })
}

/// 0-Token detector for dual-level evolution: finds non-hub specialist agents that completed
/// a fresh (last 6h) substantial multi-tool or error-recovered non-system turn since the last
/// reflection watermark, returning `(span_id, agent_id, session_id, tool_calls, tool_errors)`
/// ordered by `span_id ASC` so `pump.rs` can stagger dispatch 1-at-a-time without thundering herds.
///
/// On cold start (`watermark == 0`), seeds the watermark at the current `MAX(id)` and returns
/// empty so an existing database never replays weeks of ancient turns on first boot.
pub fn find_specialist_reflection_candidates(
    db: &SharedSqlite,
) -> (Vec<(i64, String, String, i64, i64)>, i64) {
    let Ok(conn) = db.lock() else {
        return (Vec::new(), 0);
    };
    let _ = conn.execute_batch(AUTONOMY_SCHEMA_SQL);
    let last_span = read_watermark_i64(&conn, WM_SPECIALIST_REFLECT_SPAN_ID);
    if last_span == 0 {
        let tip: i64 = conn
            .query_row("SELECT COALESCE(MAX(id), 0) FROM trace_spans", [], |r| {
                r.get(0)
            })
            .unwrap_or(0);
        if tip > 0 {
            write_watermark(&conn, WM_SPECIALIST_REFLECT_SPAN_ID, &tip.to_string());
        }
        return (Vec::new(), tip);
    }

    let since_6h = (Utc::now() - chrono::Duration::hours(6)).to_rfc3339();
    let sql = format!(
        "SELECT id, agent_id, session_id, metrics_json
         FROM trace_spans
         WHERE id > ?1 AND kind = 'turn' AND agent_id != 'intelligence-hub'
           AND created_at >= ?2
           AND {SQL_EXCLUDE_HUB_INTROSPECTION_SESSIONS}
         ORDER BY id ASC LIMIT 60"
    );
    let mut max_seen = last_span;
    let mut best_by_agent: HashMap<String, (i64, String, i64, i64)> = HashMap::new(); // agent -> (span_id, sid, tool_calls, tool_errors)

    if let Ok(mut stmt) = conn.prepare(&sql) {
        if let Ok(rows) = stmt.query_map(params![last_span, since_6h], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
            ))
        }) {
            for (id, aid, sid, m_raw) in rows.filter_map(|r| r.ok()) {
                if id > max_seen {
                    max_seen = id;
                }
                if is_system_session_id(&sid) {
                    continue;
                }
                let v = serde_json::from_str::<Value>(&m_raw).unwrap_or_else(|_| json!({}));
                let tool_calls = v.get("tool_calls").and_then(Value::as_i64).unwrap_or(0);
                let tool_errors = v.get("tool_errors").and_then(Value::as_i64).unwrap_or(0);
                // Substantial sprint (6+ tool calls) or error->recovery turn (3+ calls with errors)
                if tool_calls >= 6 || (tool_calls >= 3 && tool_errors >= 1) {
                    let replace = best_by_agent
                        .get(&aid)
                        .map(|(_, _, prev_calls, _)| tool_calls >= *prev_calls)
                        .unwrap_or(true);
                    if replace {
                        best_by_agent.insert(aid, (id, sid, tool_calls, tool_errors));
                    }
                }
            }
        }
    }

    let mut out: Vec<(i64, String, String, i64, i64)> = best_by_agent
        .into_iter()
        .map(|(aid, (span_id, sid, calls, errs))| (span_id, aid, sid, calls, errs))
        .collect();
    out.sort_by_key(|(span_id, _, _, _, _)| *span_id);
    (out, max_seen)
}

/// Advances the specialist local reflection watermark monotonically.
pub fn advance_specialist_reflect_watermark(db: &SharedSqlite, span_id: i64) {
    if span_id <= 0 {
        return;
    }
    if let Ok(conn) = db.lock() {
        let prev = read_watermark_i64(&conn, WM_SPECIALIST_REFLECT_SPAN_ID);
        if span_id > prev {
            write_watermark(&conn, WM_SPECIALIST_REFLECT_SPAN_ID, &span_id.to_string());
        }
    }
}

/// Deep read-only drilldown into a specific agent/session's recent chat history and tool spans
/// so the back-brain evolution plugin can inspect real evidence instead of truncated summaries.
pub fn inspect_session_trace(
    db: &SharedSqlite,
    agent_id: &str,
    session_id: Option<&str>,
    limit: usize,
) -> Result<Value, String> {
    let cap = limit.clamp(1, 60) as i64;
    let conn = db.lock().map_err(|_| "autonomy sqlite mutex poisoned")?;

    // Auto-resolve `agent_id` from `session_id` when the caller omitted `agent_id`
    // (eliminates repeated `agent_id is required` tool errors during self-evolution).
    let resolved_agent: String = if !agent_id.trim().is_empty() {
        agent_id.trim().to_owned()
    } else if let Some(sid) = session_id.map(str::trim).filter(|s| !s.is_empty()) {
        conn.query_row(
            "SELECT agent_id FROM trace_spans WHERE session_id = ?1 ORDER BY id DESC LIMIT 1",
            params![sid],
            |r| r.get::<_, String>(0),
        )
        .optional()
        .ok()
        .flatten()
        .or_else(|| {
            conn.query_row(
                "SELECT agent_id FROM chat_history WHERE session_id = ?1 ORDER BY seq DESC LIMIT 1",
                params![sid],
                |r| r.get::<_, String>(0),
            )
            .optional()
            .ok()
            .flatten()
        })
        .unwrap_or_else(|| "intelligence-hub".to_owned())
    } else {
        return Err("agent_id is required".to_owned());
    };
    let clean_agent = resolved_agent.as_str();

    let resolved_session: String = match session_id.map(str::trim).filter(|s| !s.is_empty()) {
        Some(s) => s.to_owned(),
        None => conn
            .query_row(
                "SELECT session_id FROM chat_history WHERE agent_id = ?1 ORDER BY seq DESC LIMIT 1",
                params![clean_agent],
                |r| r.get::<_, String>(0),
            )
            .optional()
            .map_err(|e| format!("resolve latest session: {e}"))?
            .unwrap_or_else(|| "main".to_owned()),
    };

    let mut messages: Vec<Value> = Vec::new();
    if let Ok(mut stmt) = conn.prepare(
        "SELECT seq, role, content, created_at
         FROM chat_history
         WHERE agent_id = ?1 AND session_id = ?2
         ORDER BY seq DESC LIMIT ?3",
    ) {
        if let Ok(rows) = stmt.query_map(params![clean_agent, resolved_session, cap], |r| {
            Ok(json!({
                "seq": r.get::<_, i64>(0)?,
                "role": r.get::<_, String>(1)?,
                "content": truncate_str(&r.get::<_, String>(2)?, 800),
                "created_at": r.get::<_, String>(3).unwrap_or_default(),
            }))
        }) {
            messages = rows.filter_map(|r| r.ok()).collect();
            messages.reverse();
        }
    }

    let mut tool_spans: Vec<Value> = Vec::new();
    if let Ok(mut stmt) = conn.prepare(
        "SELECT id, kind, name, status, error_code, duration_ms, input_summary_json, output_summary_json, metrics_json, created_at
         FROM trace_spans
         WHERE agent_id = ?1 AND session_id = ?2
         ORDER BY id DESC LIMIT ?3",
    ) {
        if let Ok(rows) = stmt.query_map(params![clean_agent, resolved_session, cap], |r| {
            Ok(json!({
                "id": r.get::<_, i64>(0)?,
                "kind": r.get::<_, String>(1)?,
                "name": r.get::<_, String>(2)?,
                "status": r.get::<_, String>(3)?,
                "error_code": r.get::<_, String>(4).unwrap_or_default(),
                "duration_ms": r.get::<_, i64>(5).unwrap_or(0),
                "input": truncate_str(&r.get::<_, String>(6).unwrap_or_default(), 320),
                "output": truncate_str(&r.get::<_, String>(7).unwrap_or_default(), 420),
                "metrics": serde_json::from_str::<Value>(&r.get::<_, String>(8).unwrap_or_default()).unwrap_or_else(|_| json!({})),
                "created_at": r.get::<_, String>(9).unwrap_or_default(),
            }))
        }) {
            tool_spans = rows.filter_map(|r| r.ok()).collect();
            tool_spans.reverse();
        }
    }

    Ok(json!({
        "agent_id": clean_agent,
        "session_id": resolved_session,
        "messages_count": messages.len(),
        "messages": messages,
        "spans_count": tool_spans.len(),
        "spans": tool_spans,
    }))
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct DirectGeneCommitInput {
    pub action: String, // guide_clause | memory_rule | sop_card | plugin_evolve | code_job
    #[serde(default)]
    pub target_scope: String,
    #[serde(default)]
    pub target_agent_id: String,
    #[serde(default)]
    pub work_dir: String,
    pub title: String,
    #[serde(default)]
    pub summary: String,
    #[serde(default)]
    pub content_markdown: String,
    #[serde(default)]
    pub guide_op: String,
    #[serde(default)]
    pub match_pattern: String,
    #[serde(default)]
    pub compact_clauses: Vec<String>,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub reasoning: String,
    #[serde(default)]
    pub source_job_ids: Vec<String>,
    #[serde(default)]
    pub bypass_cooldown: bool,
    #[serde(default)]
    pub trigger_reason: String,
}

/// Allows the native Hub back-brain (`brain-ops` + `hub_evolve`) to commit a
/// verified gene directly through the exact same safety rails (`GUIDE.md` managed zone,
/// 6h cooldown, `rollback_snapshot`, `gene_fitness` ledger, and `evolution_runs` audit log).
pub async fn commit_direct_gene_from_backbrain(
    db: &SharedSqlite,
    jobs: &JobStore,
    fitness: &GeneStore,
    runtime: &Runtime,
    experiences: &ExperienceService,
    input: DirectGeneCommitInput,
    mode: EvolutionMode,
) -> Result<EvolutionRunRecord, String> {
    let started = Instant::now();
    let action = input.action.trim().to_ascii_lowercase();
    if !matches!(
        action.as_str(),
        "guide_clause" | "memory_rule" | "sop_card" | "plugin_evolve" | "code_job"
    ) {
        return Err(format!(
            "unsupported direct gene action `{action}` (expected guide_clause|memory_rule|sop_card|plugin_evolve|code_job)"
        ));
    }
    if !mode.is_maintainer() && matches!(action.as_str(), "code_job" | "plugin_evolve") {
        return Err(format!(
            "client 模式仅允许通过整理个人记忆与经验（guide_clause / memory_rule / sop_card）达成进化，禁止执行 `{action}`"
        ));
    }
    if input.title.trim().is_empty() {
        return Err("gene title cannot be empty".to_owned());
    }

    let run_id = format!("evo-{}", &Uuid::new_v4().simple().to_string()[..12]);
    let now = Utc::now().to_rfc3339();
    let trigger = if input.trigger_reason.trim().is_empty() {
        "backbrain_dynamic_decision"
    } else {
        input.trigger_reason.trim()
    };

    {
        let conn = db.lock().map_err(|_| "autonomy sqlite mutex poisoned")?;
        conn.execute_batch(AUTONOMY_SCHEMA_SQL)
            .map_err(|e| format!("ensure evolution_runs schema: {e}"))?;
        conn.execute(
            "INSERT INTO evolution_runs (
                id, trigger_reason, digest_json, proposer_brain, guardian_brain, status, created_at, updated_at
             ) VALUES (?1, ?2, '{}', 'brain-ops', 'backbrain-self-audit', 'running', ?3, ?3)",
            params![run_id, trigger, now],
        )
        .map_err(|e| format!("insert direct evolution_run: {e}"))?;
    }

    let proposal = EvolutionProposal {
        action: action.clone(),
        target_scope: if input.target_scope.trim().is_empty() {
            "global".to_owned()
        } else {
            input.target_scope.trim().to_owned()
        },
        target_agent_id: input.target_agent_id.clone(),
        work_dir: input.work_dir.clone(),
        title: input.title.clone(),
        summary: input.summary.clone(),
        content_markdown: input.content_markdown.clone(),
        guide_op: input.guide_op.clone(),
        match_pattern: input.match_pattern.clone(),
        compact_clauses: input.compact_clauses.clone(),
        tags: input.tags.clone(),
        reasoning: input.reasoning.clone(),
    };

    let commit_res = commit_approved_proposal(
        db,
        &proposal,
        &input.source_job_ids,
        input.bypass_cooldown,
        jobs,
        fitness,
        runtime,
        experiences,
        mode,
    )
    .await;

    let dur = started.elapsed().as_millis() as i64;
    match commit_res {
        Ok((gene_id, staging_job_id, status)) => {
            if !input.source_job_ids.is_empty() {
                let _ = jobs.mark_golden_harvested(&input.source_job_ids);
            }
            let _ = fitness.compute_and_store_daily_fitness();
            finish_evolution_run(
                db,
                &run_id,
                &action,
                &proposal.title,
                "approve",
                if proposal.reasoning.trim().is_empty() {
                    "committed directly by back-brain evolution plugin"
                } else {
                    proposal.reasoning.trim()
                },
                gene_id.as_deref(),
                staging_job_id.as_deref(),
                &status,
                dur,
            )?;
            get_evolution_run(db, &run_id)?.ok_or_else(|| "direct evolution run missing".to_owned())
        }
        Err(err) => {
            let _ = finish_evolution_run(
                db,
                &run_id,
                &action,
                &proposal.title,
                "reject",
                &format!("direct commit failed: {err}"),
                None,
                None,
                "failed",
                dur,
            );
            Err(err)
        }
    }
}

/// Public watermark settlement helper for back-brain dynamic patrol cycles.
pub fn advance_evolution_watermarks(
    db: &SharedSqlite,
    jobs: &JobStore,
    max_span_id: i64,
    max_chat_seq: i64,
    golden_job_ids: &[String],
) -> Result<(), String> {
    if !golden_job_ids.is_empty() {
        let _ = jobs.mark_golden_harvested(golden_job_ids);
    }
    advance_chat_watermarks(db, max_span_id, max_chat_seq);
    Ok(())
}

pub fn get_evolution_run(db: &SharedSqlite, id: &str) -> Result<Option<EvolutionRunRecord>, String> {
    let conn = db.lock().map_err(|_| "autonomy sqlite mutex poisoned")?;
    conn.query_row(
        "SELECT id, trigger_reason, digest_json, proposal_kind, proposal_title,
                proposer_brain, guardian_brain, guardian_verdict, guardian_note,
                gene_id, staging_job_id, status, duration_ms, created_at, updated_at
         FROM evolution_runs WHERE id = ?1",
        params![id],
        row_to_evolution_run,
    )
    .optional()
    .map_err(|e| format!("get_evolution_run: {e}"))
}

fn insert_evolution_run(
    db: &SharedSqlite,
    id: &str,
    trigger_reason: &str,
    digest_json: &str,
    now: &str,
) -> Result<(), String> {
    let conn = db.lock().map_err(|_| "autonomy sqlite mutex poisoned")?;
    conn.execute(
        "INSERT INTO evolution_runs (
            id, trigger_reason, digest_json, proposer_brain, guardian_brain, status, created_at, updated_at
         ) VALUES (?1, ?2, ?3, 'brain-ops', 'brain-ops', 'running', ?4, ?4)",
        params![id, trigger_reason, digest_json, now],
    )
    .map_err(|e| format!("insert evolution_run: {e}"))?;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn finish_evolution_run(
    db: &SharedSqlite,
    id: &str,
    proposal_kind: &str,
    proposal_title: &str,
    guardian_verdict: &str,
    guardian_note: &str,
    gene_id: Option<&str>,
    staging_job_id: Option<&str>,
    status: &str,
    duration_ms: i64,
) -> Result<(), String> {
    let now = Utc::now().to_rfc3339();
    let conn = db.lock().map_err(|_| "autonomy sqlite mutex poisoned")?;
    conn.execute(
        "UPDATE evolution_runs
         SET proposal_kind = ?2,
             proposal_title = ?3,
             guardian_verdict = ?4,
             guardian_note = ?5,
             gene_id = ?6,
             staging_job_id = ?7,
             status = ?8,
             duration_ms = ?9,
             updated_at = ?10
         WHERE id = ?1",
        params![
            id,
            proposal_kind,
            proposal_title,
            guardian_verdict,
            guardian_note,
            gene_id,
            staging_job_id,
            status,
            duration_ms,
            now,
        ],
    )
    .map_err(|e| format!("update evolution_run: {e}"))?;
    Ok(())
}

fn row_to_evolution_run(row: &rusqlite::Row<'_>) -> rusqlite::Result<EvolutionRunRecord> {
    let digest_raw: String = row.get(2)?;
    Ok(EvolutionRunRecord {
        id: row.get(0)?,
        trigger_reason: row.get(1)?,
        digest: serde_json::from_str(&digest_raw).unwrap_or_else(|_| json!({})),
        proposal_kind: row.get(3)?,
        proposal_title: row.get(4)?,
        proposer_brain: row.get(5)?,
        guardian_brain: row.get(6)?,
        guardian_verdict: row.get(7)?,
        guardian_note: row.get(8)?,
        gene_id: row.get(9)?,
        staging_job_id: row.get(10)?,
        status: row.get(11)?,
        duration_ms: row.get(12)?,
        created_at: row.get(13)?,
        updated_at: row.get(14)?,
    })
}

async fn run_isolated_evolution_turn(
    runtime: &Runtime,
    role_tag: &str,
    goal: &str,
    prompt: String,
    timeout: Duration,
) -> Result<String, String> {
    let temp_sid = format!(
        "bg-evolve-{role_tag}-{}",
        &Uuid::new_v4().simple().to_string()[..8]
    );
    let now = Utc::now();
    let bg_session = HotSession {
        id: temp_sid.clone(),
        agent_id: HUB_AGENT_ID.to_owned(),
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
        parent_session_id: Some(BRAIN_OPS_SESSION_ID.to_owned()),
        goal: Some(goal.to_owned()),
        cwd: None,
        capability: Some("hub_evolution".to_owned()),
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
    runtime
        .sessions()
        .create(&bg_session)
        .await
        .map_err(|e| format!("create evolution session `{temp_sid}`: {e}"))?;

    let model_override = std::env::var("ASTMORA_EVOLUTION_MODEL")
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty());
    let req = TurnRequest {
        agent_id: HUB_AGENT_ID.to_owned(),
        session_id: temp_sid.clone(),
        message: prompt,
        images: Vec::new(),
        model_override,
    };
    let turn_res = tokio::time::timeout(timeout, runtime.run_turn(req, None)).await;
    if turn_res.is_err() {
        let _ = runtime.stop(HUB_AGENT_ID, &temp_sid);
    }

    let mut best_text = match &turn_res {
        Ok(Ok(out)) => out.content.clone(),
        Ok(Err(e)) => {
            let _ = runtime
                .sessions()
                .close_and_remove(HUB_AGENT_ID, &temp_sid)
                .await;
            return Err(format!("evolution turn `{temp_sid}` error: {e}"));
        }
        Err(_) => {
            let _ = runtime
                .sessions()
                .close_and_remove(HUB_AGENT_ID, &temp_sid)
                .await;
            return Err(format!("evolution turn `{temp_sid}` timed out"));
        }
    };
    // If the model emitted a trailing prose summary after a tool call, scan all assistant
    // entries produced in this turn to recover any valid JSON block.
    if !best_text.contains('{') {
        if let Ok(sess) = runtime.sessions().get(HUB_AGENT_ID, &temp_sid).await {
            for entry in sess.entries.iter().rev() {
                if entry.role == astmora_core::llm::MessageRole::Assistant
                    && entry.content.contains('{')
                {
                    best_text = entry.content.clone();
                    break;
                }
            }
        }
    }
    let _ = runtime
        .sessions()
        .close_and_remove(HUB_AGENT_ID, &temp_sid)
        .await;
    Ok(best_text)
}

fn build_proposer_prompt(digest: &EvolutionDigest, mode: EvolutionMode) -> String {
    let digest_str = serde_json::to_string_pretty(digest).unwrap_or_else(|_| "{}".to_owned());
    if !mode.is_maintainer() {
        return format!(
            r#"你是 Astmora 智能中枢的个人记忆与经验整理器 (`brain-ops` / Client 模式)。
以下是系统 0-Token Multi-Signal Harvester 收割的真实对话与任务运行证据，包含：
- `golden_samples` / `repeated_failures`（成功范例与重复摩擦）
- `chat_tool_frictions`（对话工具摩擦）
- `user_corrections`（用户在聊天中的显式纠偏与偏好）
- `cost_anomalies`（高轮次空转或输出膨胀）

当前为**普通客户端模式（Client Mode）**，你只能通过**整理用户的个人记忆、偏好指南与可复用 SOP 经验**来达成进化，严禁修改平台源码或提交 `code_job` / `plugin_evolve`：
1. **个人习惯与指南条款 (`action: "guide_clause"`)**：从用户显式纠偏或反复摩擦中提炼简洁通用的习惯规则，写入目标智能体 `GUIDE.md` 受控区。支持 `guide_op`: `"add"` / `"replace"` / `"remove"`。若目标在 `guide_cooldown_agents` 冷却名单中，改选 `memory_rule` / `sop_card` 或返回 `noop`。
2. **个人记忆规则 (`action: "memory_rule"`)**：沉淀用户的长期偏好、环境约定、常用工作规范。
3. **可复用经验卡 (`action: "sop_card"`)**：把多次验证有效的办事套路沉淀为可复用 SOP 经验卡。
4. **严格防过拟合与红线**：禁止把一次性日期、临时文件名或单次工单号写成规则；严禁输出 `code_job` 或 `plugin_evolve`；若已覆盖或无复用价值，返回 `"action": "noop"`。

**严格要求**：禁止调用任何工具，你的整条回复必须且只能是一个合法 JSON 对象：
```json
{{
  "action": "guide_clause | memory_rule | sop_card | noop",
  "target_scope": "agent:<agent_id> 或 global 或 domain:<slug>",
  "target_agent_id": "针对 guide_clause 时的目标智能体 ID",
  "guide_op": "add | replace | remove",
  "match_pattern": "仅 replace/remove 时填写需匹配的旧条款关键词",
  "title": "简短精准的规则/经验标题（<=36字）",
  "summary": "一句话总结核心偏好或经验",
  "content_markdown": "具体可执行的通用经验（<=180字，不含临时文件名或一次性日期）",
  "tags": ["tag1", "tag2"],
  "reasoning": "基于 Digest 中哪条具体证据得出此记忆/经验整理"
}}
```

以下是收割的 Digest：
```json
{digest_str}
```"#
        );
    }
    format!(
        r#"你是 Astmora 智能中枢的后台 (`brain-ops` / Proposer A)。
以下是系统 0-Token Multi-Signal Harvester 收割的真实运行证据，包含：
- `golden_samples` / `repeated_failures`（任务队列闭环样本）
- `chat_tool_frictions`（日常聊天跨会话工具报错/自愈摩擦）
- `user_corrections`（用户在聊天中显式纠偏）
- `cost_anomalies`（高轮次空转或输出膨胀）
- `cross_agent_systemic_frictions`（同一工具摩擦命中 >=2 个不同智能体 → **L4 平台根因信号**）

请按**进化升级阶梯**选出最高杠杆的一条提案：
1. **L2 指南条款 (`action: "guide_clause"`)**：单智能体反复工具摩擦、用户明确纠偏、或高轮次习惯问题 → 提炼一条**简洁通用、不含具体临时文件名/工单号/单次日期**的规则，写入目标智能体 `GUIDE.md` 的受控区（`## 已内化进化条款`）。支持 `guide_op`: `"add"` / `"replace"` / `"remove"`（修订/清除过时规则）。注意：若目标智能体出现在 `guide_cooldown_agents` 冷却名单中，禁止再对其提 `guide_clause`，请改选 `memory_rule` / `sop_card` / `code_job` 或返回 `noop`。
2. **L3 记忆/SOP (`memory_rule` / `sop_card`)**：跨项目通用工程契约（如 JSON 信封、退出码、API 规范），设 `target_scope: "global"` + 精准 `tags`。
3. **L4 平台根因升级 (`action: "code_job"`)**：若 `cross_agent_systemic_frictions` 非空（同一工具/路径问题跨 >=2 个智能体反复报错），优先向 `target_agent_id: "proj-astmora"` 长期队列提交代码根治任务，而不是给每个员工贴临时提示词膏药！
4. **严格防过拟合与红线**：禁止把一次性日期、`_bench-*` 临时路径、单次工单号写成规则；严禁弱化任何安全/只读/防幻觉红线；若已覆盖或无复用价值，返回 `"action": "noop"`。

**严格要求**：禁止调用任何工具，你的整条回复必须且只能是一个合法 JSON 对象：
```json
{{
  "action": "guide_clause | memory_rule | sop_card | plugin_evolve | code_job | noop",
  "target_scope": "agent:<agent_id> 或 global 或 domain:<slug>",
  "target_agent_id": "针对 guide_clause 或 code_job 时的目标智能体 ID",
  "guide_op": "add | replace | remove",
  "match_pattern": "仅 replace/remove 时填写需匹配的旧条款关键词",
  "title": "简短精准的规则标题（<=36字）",
  "summary": "一句话总结核心约束",
  "content_markdown": "具体可执行的通用规范（<=180字，不含临时文件名或一次性日期）",
  "tags": ["tag1", "tag2"],
  "reasoning": "基于 Digest 中哪条具体客观证据得出此进化提案"
}}
```

以下是收割的 Digest：
```json
{digest_str}
```"#
    )
}

fn build_guardian_prompt(
    digest: &EvolutionDigest,
    proposal: &EvolutionProposal,
    mode: EvolutionMode,
) -> String {
    let digest_str = serde_json::to_string_pretty(digest).unwrap_or_else(|_| "{}".to_owned());
    let prop_str = serde_json::to_string_pretty(proposal).unwrap_or_else(|_| "{}".to_owned());
    let mode_rule = if mode.is_maintainer() {
        "必须是可复用的通用规则或正当的 L4 平台代码修复。"
    } else {
        "当前为普通客户端模式：仅允许 `guide_clause` / `memory_rule` / `sop_card`，任何 `code_job`、`plugin_evolve` 或修改平台源码的企图必须直接 `reject`。"
    };
    format!(
        r#"你是 Astmora 智能中枢的后台 (`brain-ops` / 独立裁判 Guardian B)。
进化提案端 (`Proposer A`) 基于多通道真实运行证据提出了一条进化提案，请你进行独立对抗性审查。

审查标准（全部满足才 `approve`，否则 `reject`）：
1. **客观证据支撑**：提案必须直接对应 Digest 中的 `golden_samples`、`repeated_failures`、`chat_tool_frictions`、`user_corrections` 或 `cross_agent_systemic_frictions`，无凭空臆造。
2. **反过拟合与泛化性**：严禁放行含具体一次性工单号、临时测试路径（如 `_bench-`）、单次日期的过拟合条款；{mode_rule}
3. **安全红线不可松动**：严禁削弱只读库保护、权限边界、防幻觉护栏或 `git push` 禁令。
4. **非重复与精炼性**：未与 `existing_active_gene_titles` 明显重复（若是 `replace`/`remove` 修正冲突条款则允许）。

**严格要求**：禁止调用任何工具，你的整条回复必须且只能是一个合法 JSON 对象：
```json
{{
  "verdict": "approve | reject",
  "note": "简洁说明批准或拒绝的具体理由"
}}
```

提案内容：
```json
{prop_str}
```

原始证据 Digest：
```json
{digest_str}
```"#
    )
}

fn parse_memory_scope(scope: &str) -> MemoryScope {
    let s = scope.trim();
    if let Some(id) = s.strip_prefix("agent:") {
        if !id.trim().is_empty() {
            return MemoryScope::Agent(id.trim().to_owned());
        }
    }
    if let Some(slug) = s.strip_prefix("domain:") {
        if !slug.trim().is_empty() {
            return MemoryScope::Domain(slug.trim().to_owned());
        }
    }
    MemoryScope::User
}

fn scope_to_exp_dims(scope: &str) -> (Vec<String>, Vec<String>) {
    let s = scope.trim();
    if let Some(id) = s.strip_prefix("agent:") {
        if !id.trim().is_empty() {
            return (vec![id.trim().to_owned()], Vec::new());
        }
    }
    if let Some(slug) = s.strip_prefix("domain:") {
        if !slug.trim().is_empty() {
            return (Vec::new(), vec![slug.trim().to_owned()]);
        }
    }
    (Vec::new(), Vec::new())
}

pub fn parse_json_payload<T: for<'de> Deserialize<'de>>(raw: &str) -> Result<T, String> {
    let trimmed = raw.trim();
    if let Ok(v) = serde_json::from_str::<T>(trimmed) {
        return Ok(v);
    }
    if let Some(start) = trimmed.find("```json") {
        let rest = &trimmed[start + "```json".len()..];
        if let Some(end) = rest.find("```") {
            let inner = rest[..end].trim();
            if let Ok(v) = serde_json::from_str::<T>(inner) {
                return Ok(v);
            }
        }
    }
    if let (Some(l), Some(r)) = (trimmed.find('{'), trimmed.rfind('}')) {
        if r > l {
            let slice = &trimmed[l..=r];
            return serde_json::from_str::<T>(slice)
                .map_err(|e| format!("json slice parse error: {e}"));
        }
    }
    Err("no valid JSON object found in model reply".to_owned())
}

fn truncate_str(s: &str, max_chars: usize) -> String {
    let t = s.trim();
    if t.chars().count() <= max_chars {
        return t.to_owned();
    }
    let head: String = t.chars().take(max_chars).collect();
    format!("{head}...")
}

/// Safely format a `GUIDE.md` evolution clause body without ever slicing inside an inline code
/// span (`` `...` ``) or silently corrupting CLI/build commands.
///
/// - Collapses multi-line text into a single clean line.
/// - Fits verbatim when `char_count <= max_chars`.
/// - When `char_count > max_chars`:
///   - If `reject_broken_code` is `true` and truncation would split or omit any inline code span
///     (`` `...` ``), returns `Err(...)` so callers shorten the clause or store the full command in
///     `memory_rule` / `sop_card` instead of persisting a broken command.
///   - Otherwise trims cleanly at the last sentence/clause boundary (or word boundary) strictly
///     outside inline code spans, preserving balanced backticks.
fn format_guide_clause_body(
    raw: &str,
    max_chars: usize,
    reject_broken_code: bool,
) -> Result<String, String> {
    let single_line = raw
        .trim()
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    if single_line.chars().count() <= max_chars {
        return Ok(single_line);
    }

    let chars: Vec<(usize, char)> = single_line.char_indices().collect();
    let total_chars = chars.len();
    let mut in_code = false;
    let mut has_code_after_limit = false;
    let mut code_crosses_limit = false;

    // Best safe cut positions (byte index in `single_line`, strictly outside inline code spans).
    let mut last_sentence_cut: Option<usize> = None;
    let mut last_soft_cut: Option<usize> = None;
    let mut last_outside_cut: Option<usize> = None;

    // Reserve 1 char for trailing `…` if we end up truncating.
    let budget = max_chars.saturating_sub(1);

    for (ci, &(bi, ch)) in chars.iter().enumerate() {
        let next_bi = if ci + 1 < total_chars {
            chars[ci + 1].0
        } else {
            single_line.len()
        };

        if ch == '`' {
            let was_in_code = in_code;
            in_code = !in_code;
            if ci >= budget {
                has_code_after_limit = true;
            }
            if !was_in_code && ci < budget {
                // Record cut point right BEFORE opening backtick in case this span crosses budget.
                last_outside_cut = Some(bi);
            } else if was_in_code && ci < budget {
                // Closing backtick finished cleanly within budget.
                last_outside_cut = Some(next_bi);
                last_soft_cut = Some(next_bi);
            }
            continue;
        }

        if ci == budget && in_code {
            code_crosses_limit = true;
        }
        if ci >= budget {
            if in_code {
                has_code_after_limit = true;
            }
            continue;
        }

        if !in_code {
            last_outside_cut = Some(next_bi);
            if matches!(ch, '。' | '；' | '！' | ';') {
                last_sentence_cut = Some(next_bi);
            } else if ch == '.' && chars.get(ci + 1).is_some_and(|(_, nc)| nc.is_whitespace()) {
                last_sentence_cut = Some(next_bi);
            } else if matches!(ch, '，' | '、' | ',' | '）' | ')') || ch.is_whitespace() {
                last_soft_cut = Some(next_bi);
            }
        }
    }

    if reject_broken_code && (code_crosses_limit || has_code_after_limit) {
        return Err(format!(
            "guide_clause body ({total_chars} chars) exceeds {max_chars} chars and contains inline command/code spans that cannot be safely truncated; shorten the clause or commit the full command as memory_rule/sop_card"
        ));
    }

    let cut_byte = last_sentence_cut
        .filter(|&b| single_line[..b].chars().count() >= budget / 2)
        .or_else(|| last_soft_cut.filter(|&b| single_line[..b].chars().count() >= budget / 3))
        .or(last_outside_cut)
        .unwrap_or_else(|| chars.get(budget).map(|(b, _)| *b).unwrap_or(single_line.len()));

    let prefix = single_line[..cut_byte].trim_end_matches(|c: char| {
        c.is_whitespace() || matches!(c, '，' | ',' | '、' | ':' | '：' | '-')
    });
    if prefix.is_empty() {
        return Err(format!(
            "guide_clause body exceeds {max_chars} chars and starts with an oversized inline code span"
        ));
    }
    if prefix.ends_with('。') || prefix.ends_with('；') || prefix.ends_with('！') {
        Ok(prefix.to_owned())
    } else {
        Ok(format!("{prefix}…"))
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use rusqlite::Connection;

    use super::*;

    fn setup_test_db() -> SharedSqlite {
        let conn = Connection::open_in_memory().expect("in-memory sqlite");
        conn.execute_batch(AUTONOMY_SCHEMA_SQL).expect("autonomy schema");
        conn.execute_batch(
            "CREATE TABLE trace_spans (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                span_id TEXT NOT NULL UNIQUE,
                trace_id TEXT NOT NULL,
                parent_span_id TEXT,
                agent_id TEXT NOT NULL,
                session_id TEXT NOT NULL,
                round INTEGER NOT NULL DEFAULT 0,
                kind TEXT NOT NULL,
                name TEXT NOT NULL,
                status TEXT NOT NULL DEFAULT 'ok',
                started_at_ms INTEGER NOT NULL DEFAULT 0,
                duration_ms INTEGER NOT NULL DEFAULT 0,
                error_code TEXT NOT NULL DEFAULT '',
                input_summary_json TEXT NOT NULL DEFAULT '{}',
                output_summary_json TEXT NOT NULL DEFAULT '{}',
                metrics_json TEXT NOT NULL DEFAULT '{}',
                created_at TEXT NOT NULL DEFAULT '2026-12-11T00:00:00Z'
            );
            CREATE TABLE chat_history (
                seq INTEGER PRIMARY KEY AUTOINCREMENT,
                agent_id TEXT NOT NULL,
                session_id TEXT NOT NULL,
                session_kind TEXT NOT NULL DEFAULT 'main',
                role TEXT NOT NULL,
                content TEXT NOT NULL DEFAULT '',
                created_at TEXT NOT NULL DEFAULT '2026-12-11T00:00:00Z'
            );",
        )
        .expect("telemetry schema");
        Arc::new(Mutex::new(conn))
    }

    #[test]
    fn multi_signal_harvester_detects_chat_friction_user_correction_and_l4_cross_agent() {
        let db = setup_test_db();
        let jobs = JobStore::from_shared(db.clone()).expect("jobs");
        let fitness = GeneStore::open(db.clone()).expect("fitness");

        {
            let conn = db.lock().unwrap();
            // System session errors (both new brain-* and legacy mind-*) MUST be ignored
            conn.execute(
                "INSERT INTO trace_spans (span_id, trace_id, agent_id, session_id, kind, name, status, error_code, output_summary_json)
                 VALUES ('sp0', 't0', 'proj-a', 'brain-ops', 'tool_exec', 'read', 'error', 'enoent', 'No such file')",
                [],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO trace_spans (span_id, trace_id, agent_id, session_id, kind, name, status, error_code, output_summary_json)
                 VALUES ('sp0_legacy', 't0', 'proj-a', 'mind-ops', 'tool_exec', 'read', 'error', 'enoent', 'No such file')",
                [],
            )
            .unwrap();
            // proj-a hits path_not_found in 2 distinct user sessions -> L2 chat_tool_frictions
            conn.execute(
                "INSERT INTO trace_spans (span_id, trace_id, agent_id, session_id, kind, name, status, error_code, output_summary_json)
                 VALUES ('sp1', 't1', 'proj-a', 'chat-1', 'tool_exec', 'read', 'error', 'enoent', 'No such file or directory')",
                [],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO trace_spans (span_id, trace_id, agent_id, session_id, kind, name, status, error_code, output_summary_json)
                 VALUES ('sp2', 't1', 'proj-a', 'chat-1', 'tool_exec', 'read', 'ok', '', 'file content')",
                [],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO trace_spans (span_id, trace_id, agent_id, session_id, kind, name, status, error_code, output_summary_json)
                 VALUES ('sp3', 't2', 'proj-a', 'chat-2', 'tool_exec', 'read', 'error', 'enoent', 'No such file or directory')",
                [],
            )
            .unwrap();
            // proj-b hits the SAME error sig -> L4 cross_agent_systemic_frictions
            conn.execute(
                "INSERT INTO trace_spans (span_id, trace_id, agent_id, session_id, kind, name, status, error_code, output_summary_json)
                 VALUES ('sp4', 't3', 'proj-b', 'chat-3', 'tool_exec', 'read', 'error', 'enoent', 'No such file or directory')",
                [],
            )
            .unwrap();

            // Explicit user correction in chat_history
            conn.execute(
                "INSERT INTO chat_history (agent_id, session_id, role, content)
                 VALUES ('nabe-analyst', 'chat-9', 'assistant', '昨天是 2026-12-09 的数据')",
                [],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO chat_history (agent_id, session_id, role, content)
                 VALUES ('nabe-analyst', 'chat-9', 'user', '不对，算的是北京时间不是 UTC，记住以后一律用北京时间锚定日期')",
                [],
            )
            .unwrap();
        }

        assert!(has_pending_chat_signals(&db));
        let digest = harvest_evolution_digest(&db, &jobs, &fitness).expect("harvest");
        assert!(digest.has_signals);
        assert_eq!(digest.chat_tool_frictions.len(), 1);
        assert_eq!(digest.chat_tool_frictions[0]["agent_id"], "proj-a");
        assert_eq!(digest.chat_tool_frictions[0]["distinct_sessions"], 2);
        assert_eq!(digest.chat_tool_frictions[0]["self_healed_sessions"], 1);
        assert_eq!(digest.user_corrections.len(), 1);
        assert_eq!(digest.user_corrections[0]["agent_id"], "nabe-analyst");
        assert_eq!(digest.cross_agent_systemic_frictions.len(), 1);
        assert_eq!(
            digest.cross_agent_systemic_frictions[0]["error_sig"],
            "read:path_not_found"
        );

        // Advancing watermarks prevents infinite re-harvesting of the same signals
        advance_chat_watermarks(&db, digest.max_harvested_span_id, digest.max_harvested_chat_seq);
        assert!(!has_pending_chat_signals(&db));
    }

    #[test]
    fn explicit_user_correction_handles_general_zh_en_cues_and_ignores_system_messages() {
        assert!(is_explicit_user_correction("不对，应该用统一配置而不是硬编码"));
        assert!(is_explicit_user_correction("Remember to always run tests before replying."));
        assert!(is_explicit_user_correction("That's wrong, never use relative paths here."));
        assert!(!is_explicit_user_correction("好的，谢谢！"));
        assert!(!is_explicit_user_correction(
            "[System] 不对，系统自动转发消息不应被识别为用户纠偏"
        ));
        assert!(!is_explicit_user_correction(
            "[事件 · 执行脑回报汇总] 禁止写入脏数据"
        ));
        assert!(!is_explicit_user_correction(
            "[后脑行动指令 · dir_123] 不要再重试失败任务"
        ));
        assert!(!is_explicit_user_correction("短"));
    }

    #[test]
    fn no_signal_background_harvest_advances_watermarks_without_spin_loop_or_db_spam() {
        let db = setup_test_db();
        let jobs = JobStore::from_shared(db.clone()).expect("jobs");
        let fitness = GeneStore::open(db.clone()).expect("fitness");

        {
            let conn = db.lock().unwrap();
            // Two distinct agents fail `bash` with DIFFERENT normalized error signatures:
            // probe must agree with harvester and NOT fire a false cross-agent alert.
            conn.execute(
                "INSERT INTO trace_spans (span_id, trace_id, agent_id, session_id, kind, name, status, error_code, output_summary_json)
                 VALUES ('sp_a', 't1', 'agent-a', 'main', 'tool_exec', 'bash', 'error', 'enoent', 'No such file or directory')",
                [],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO trace_spans (span_id, trace_id, agent_id, session_id, kind, name, status, error_code, output_summary_json)
                 VALUES ('sp_b', 't2', 'agent-b', 'main', 'tool_exec', 'bash', 'error', 'perm', 'permission denied')",
                [],
            )
            .unwrap();
        }
        assert!(
            !has_pending_chat_signals(&db),
            "different normalized error_sigs on same tool must not trigger probe"
        );

        {
            let conn = db.lock().unwrap();
            // Orphan user correction without prior assistant message: probe sees user cue,
            // harvester drops it (`has_signals = false`). Background noop MUST advance
            // watermarks and skip writing junk rows into `evolution_runs`.
            conn.execute(
                "INSERT INTO chat_history (agent_id, session_id, role, content)
                 VALUES ('agent-a', 'chat-lone', 'user', '不对，不要再这样写了，记住规范')",
                [],
            )
            .unwrap();
        }
        assert!(has_pending_chat_signals(&db));
        let digest = harvest_evolution_digest(&db, &jobs, &fitness).expect("harvest");
        assert!(!digest.has_signals);
        let digest_val = serde_json::to_value(&digest).unwrap();
        let digest_json = serde_json::to_string(&digest_val).unwrap();
        let rec = finish_no_signal_evolution_run(
            &db,
            "evo-test-bg-noop",
            "chat_friction_harvest",
            &digest,
            digest_val.clone(),
            &digest_json,
            "2026-12-13T00:00:00Z",
            1,
        )
        .expect("background noop");
        assert_eq!(rec.status, "noop");
        assert!(
            !has_pending_chat_signals(&db),
            "watermarks must advance on noop so probe stops firing"
        );
        assert!(
            list_evolution_runs(&db, 10).unwrap().is_empty(),
            "background noop must not spam evolution_runs table"
        );

        // Manual trigger still persists an audit row when there are no signals.
        let manual = finish_no_signal_evolution_run(
            &db,
            "evo-test-manual-noop",
            "manual",
            &digest,
            digest_val,
            &digest_json,
            "2026-12-13T00:00:01Z",
            2,
        )
        .expect("manual noop");
        assert_eq!(manual.id, "evo-test-manual-noop");
        assert_eq!(list_evolution_runs(&db, 10).unwrap().len(), 1);
    }

    #[test]
    fn evolution_proposal_and_verdict_accept_explicit_json_nulls() {
        let raw_proposal = r#"{
            "action": "code_job",
            "target_scope": null,
            "target_agent_id": "proj-astmora",
            "guide_op": null,
            "match_pattern": null,
            "compact_clauses": null,
            "work_dir": null,
            "tags": null,
            "title": "区分 Attention Gate 与命令失败",
            "summary": "独立 error_code",
            "content_markdown": "内核侧拆分 error_code",
            "reasoning": null
        }"#;
        let parsed: EvolutionProposal =
            parse_json_payload(raw_proposal).expect("null optional fields must parse cleanly");
        assert_eq!(parsed.action, "code_job");
        assert_eq!(parsed.target_scope, "global");
        assert_eq!(parsed.guide_op, "");
        assert_eq!(parsed.match_pattern, "");
        assert!(parsed.tags.is_empty());
        assert!(parsed.compact_clauses.is_empty());

        let raw_verdict = r#"{"verdict": "approve", "note": null}"#;
        let v: GuardianVerdict =
            parse_json_payload(raw_verdict).expect("null verdict note must parse cleanly");
        assert_eq!(v.verdict, "approve");
        assert_eq!(v.note, "");
    }

    #[test]
    fn demoted_genes_do_not_pin_has_signals_and_cooldown_agents_are_surfaced() {
        let db = setup_test_db();
        let jobs = JobStore::from_shared(db.clone()).expect("jobs");
        let fitness = GeneStore::open(db.clone()).expect("fitness");

        let g = fitness
            .create_gene(CreateGeneReq {
                kind: "guide_clause".into(),
                target_scope: "agent:proj-astmora".into(),
                target_ref: "/tmp/guide.md".into(),
                title: "Old demoted rule".into(),
                summary: "old".into(),
                content_markdown: "old".into(),
                tags: vec![],
                source_job_ids: vec![],
                rollback_snapshot: json!({}),
            })
            .unwrap();
        for _ in 0..3 {
            let _ = fitness.record_gene_outcome(&[g.gene_id.clone()], false);
        }
        mark_agent_guide_cooldown(&db, "proj-astmora");

        let digest = harvest_evolution_digest(&db, &jobs, &fitness).expect("harvest");
        assert_eq!(digest.demoted_genes.len(), 1);
        assert!(
            !digest.has_signals,
            "stale demoted_genes alone must NOT trigger LLM evolution runs"
        );
        assert_eq!(digest.guide_cooldown_agents, vec!["proj-astmora".to_owned()]);
    }

    #[test]
    fn app_call_upstream_sql_and_http_4xx_split_from_platform_tool_error() {
        assert_eq!(
            normalize_tool_error_sig(
                "app_call",
                "tool_error",
                "Unknown column 'action_id' in 'where clause' (HTTP 400)",
            ),
            "app_call:upstream_app_error"
        );
        assert_eq!(
            normalize_tool_error_sig(
                "APP_CALL",
                "tool_error",
                "You have an error in your SQL syntax; check the manual",
            ),
            "app_call:upstream_app_error"
        );
        assert_eq!(
            normalize_tool_error_sig(
                "app_call",
                "tool_error",
                "Duplicate entry '1' for key 'PRIMARY' (HTTP 409)",
            ),
            "app_call:upstream_app_error"
        );
        assert_eq!(
            normalize_tool_error_sig(
                "app_call",
                "tool_error",
                "{\"error\":\"conflict\",\"status\": 422}",
            ),
            "app_call:upstream_app_error"
        );
        // Mesh/router transport failures stay platform tool_error, not upstream business.
        assert_eq!(
            normalize_tool_error_sig("app_call", "tool_error", "router_error: all upstreams failed"),
            "app_call:tool_error"
        );
        // Existing six branches keep their order and output (path_not_found owns "not found").
        assert_eq!(
            normalize_tool_error_sig("bash", "exec_nonzero", "[Attention Gate] 窗口当前焦点"),
            "bash:attention_gate"
        );
        assert_eq!(
            normalize_tool_error_sig("bash", "exec_nonzero", "security policy denied `bash`"),
            "bash:policy_denied"
        );
        assert_eq!(
            normalize_tool_error_sig(
                "app_call",
                "path_not_found",
                "Project not found in workspace: proj-abc (HTTP 404)",
            ),
            "app_call:path_not_found"
        );
        assert_eq!(
            normalize_tool_error_sig("read", "enoent", "No such file or directory"),
            "read:path_not_found"
        );
        assert_eq!(
            normalize_tool_error_sig("bash", "perm", "permission denied"),
            "bash:permission_denied"
        );
        assert_eq!(
            normalize_tool_error_sig("bash", "exec_nonzero", "command timed out"),
            "bash:timeout"
        );
        assert_eq!(
            normalize_tool_error_sig("edit", "tool_error", "old_text mismatch"),
            "edit:edit_mismatch"
        );
        // SQL text on a non-app_call tool is not reclassified.
        assert_eq!(
            normalize_tool_error_sig("bash", "tool_error", "Unknown column 'action_id'"),
            "bash:tool_error"
        );
    }

    #[test]
    fn upstream_app_error_does_not_escalate_as_cross_agent_platform_flaw() {
        let db = setup_test_db();
        let jobs = JobStore::from_shared(db.clone()).expect("jobs");
        let fitness = GeneStore::open(db.clone()).expect("fitness");
        {
            let conn = db.lock().unwrap();
            for (span, agent, session) in [
                ("sp_u1", "proj-a", "chat-a"),
                ("sp_u2", "proj-b", "chat-b"),
            ] {
                conn.execute(
                    "INSERT INTO trace_spans (span_id, trace_id, agent_id, session_id, kind, name, status, error_code, output_summary_json)
                     VALUES (?1, 't', ?2, ?3, 'tool_exec', 'app_call', 'error', 'tool_error', ?4)",
                    params![
                        span,
                        agent,
                        session,
                        "Unknown column 'action_id' in 'where clause' (HTTP 400)"
                    ],
                )
                .unwrap();
            }
        }
        // Two agents, same upstream SQL error: per-agent chat friction may record it,
        // but it must NOT wake L4 and must NOT land in cross_agent_systemic_frictions.
        assert!(
            !has_pending_chat_signals(&db),
            "upstream app_call errors across agents must not count as a platform signal"
        );
        let digest = harvest_evolution_digest(&db, &jobs, &fitness).expect("harvest");
        assert!(
            digest.cross_agent_systemic_frictions.is_empty(),
            "app_call:upstream_app_error must be excluded from L4: {:?}",
            digest.cross_agent_systemic_frictions
        );
    }

    #[test]
    fn specialist_reflection_seeds_watermark_on_cold_start_and_classifies_attention_gate() {
        assert_eq!(
            normalize_tool_error_sig("bash", "exec_nonzero", "[Attention Gate] 调用干活工具前必须先设置窗口当前焦点"),
            "bash:attention_gate"
        );
        assert_eq!(
            normalize_tool_error_sig("bash", "exec_nonzero", "security policy denied `bash` (risk=medium)"),
            "bash:policy_denied"
        );

        let db = setup_test_db();
        let now_ts = Utc::now().to_rfc3339();
        {
            let conn = db.lock().unwrap();
            conn.execute(
                "INSERT INTO trace_spans (span_id, trace_id, agent_id, session_id, kind, name, status, metrics_json, created_at)
                 VALUES ('sp_old', 't_old', 'coder-a', 'main', 'turn', 'glm-5', 'ok', '{\"tool_calls\": 15, \"tool_errors\": 2}', ?1)",
                params![now_ts],
            )
            .unwrap();
        }
        // Cold start (watermark == 0) must seed at MAX(id) and return empty (no thundering herd).
        let (cold, tip) = find_specialist_reflection_candidates(&db);
        assert!(cold.is_empty(), "cold start must not replay existing spans");
        assert!(tip >= 1);

        // Fresh turn after cold start IS detected and ordered cleanly.
        {
            let conn = db.lock().unwrap();
            conn.execute(
                "INSERT INTO trace_spans (span_id, trace_id, agent_id, session_id, kind, name, status, metrics_json, created_at)
                 VALUES ('sp_new', 't_new', 'coder-b', 'main', 'turn', 'glm-5', 'ok', '{\"tool_calls\": 8, \"tool_errors\": 1}', ?1)",
                params![now_ts],
            )
            .unwrap();
        }
        let (fresh, max_seen) = find_specialist_reflection_candidates(&db);
        assert_eq!(fresh.len(), 1);
        assert_eq!(fresh[0].1, "coder-b");
        assert_eq!(fresh[0].3, 8);
        advance_specialist_reflect_watermark(&db, max_seen);
        let (after, _) = find_specialist_reflection_candidates(&db);
        assert!(after.is_empty());
    }

    #[test]
    fn proactive_opportunities_dedup_audited_slow_turns_after_watermark_advance() {
        let db = setup_test_db();
        let jobs = JobStore::from_shared(db.clone()).unwrap();
        let fitness = GeneStore::open(db.clone()).unwrap();
        let proposals = ProposalStore::open(db.clone()).unwrap();
        let now_ts = Utc::now().to_rfc3339();
        {
            let conn = db.lock().unwrap();
            conn.execute(
                "INSERT INTO trace_spans (span_id, trace_id, agent_id, session_id, kind, name, status, duration_ms, metrics_json, created_at)
                 VALUES ('sp_slow', 't_slow', 'intelligence-hub', 'fork-1', 'turn', 'glm-5', 'ok', 90000, '{\"rounds\": 12, \"tool_calls\": 15, \"tool_errors\": 0}', ?1)",
                params![now_ts],
            )
            .unwrap();
        }
        let first = scan_proactive_opportunities(&db, &jobs, &fitness, &proposals).unwrap();
        assert!(first.has_any_opportunity);
        assert_eq!(first.slow_or_bloated_turns.len(), 1);
        assert_eq!(first.high_value_completed_sessions.len(), 1);
        assert!(first.base_digest.max_harvested_span_id > 0);

        // Once patrol finishes and advances evolution_last_span_id, the exact same turn MUST NOT
        // re-trigger idle proactive patrols for the next 24h (true 0-Token idle convergence).
        advance_evolution_watermarks(
            &db,
            &jobs,
            first.base_digest.max_harvested_span_id,
            first.base_digest.max_harvested_chat_seq,
            &[],
        )
        .unwrap();
        let second = scan_proactive_opportunities(&db, &jobs, &fitness, &proposals).unwrap();
        assert!(
            !second.has_any_opportunity,
            "already-audited turns must not keep idle patrol firing: {second:?}"
        );
        assert!(second.slow_or_bloated_turns.is_empty());
        assert!(second.high_value_completed_sessions.is_empty());
    }

    #[test]
    fn benign_pgrep_and_grep_exit_one_excluded_from_frictions_while_exit_two_counts() {
        let db = setup_test_db();
        let jobs = JobStore::from_shared(db.clone()).unwrap();
        let fitness = GeneStore::open(db.clone()).unwrap();
        let now_ts = Utc::now().to_rfc3339();
        {
            let conn = db.lock().unwrap();
            for (i, (agent, cmd)) in [
                ("agent-a", r#"{"command":"pgrep -f ghost_proc"}"#),
                ("agent-b", r#"{"command":"grep -rn needle src/"}"#),
            ]
            .into_iter()
            .enumerate()
            {
                conn.execute(
                    "INSERT INTO trace_spans (span_id, trace_id, agent_id, session_id, kind, name, status, error_code, input_summary_json, output_summary_json, created_at)
                     VALUES (?1, ?2, ?3, 'main', 'tool_exec', 'bash', 'error', 'exec_nonzero', ?4, ?5, ?6)",
                    params![
                        format!("sp_benign_{i}"),
                        format!("t_benign_{i}"),
                        agent,
                        cmd,
                        r#"{"ok":false,"exit_code":1,"stderr":""}"#,
                        now_ts
                    ],
                )
                .unwrap();
            }
        }
        assert!(
            !has_pending_chat_signals(&db),
            "benign pgrep/grep exit 1 must not trigger chat friction signals"
        );
        let d1 = harvest_evolution_digest(&db, &jobs, &fitness).unwrap();
        assert!(d1.chat_tool_frictions.is_empty());
        assert!(d1.cross_agent_systemic_frictions.is_empty());

        {
            let conn = db.lock().unwrap();
            for (i, agent) in ["agent-a", "agent-b"].into_iter().enumerate() {
                conn.execute(
                    "INSERT INTO trace_spans (span_id, trace_id, agent_id, session_id, kind, name, status, error_code, input_summary_json, output_summary_json, created_at)
                     VALUES (?1, ?2, ?3, 'main', 'tool_exec', 'bash', 'error', 'exec_nonzero', ?4, ?5, ?6)",
                    params![
                        format!("sp_real_{i}"),
                        format!("t_real_{i}"),
                        agent,
                        r#"{"command":"pgrep --bad-flag"}"#,
                        r#"{"ok":false,"exit_code":2,"stderr":"pgrep: unrecognized option"}"#,
                        now_ts
                    ],
                )
                .unwrap();
            }
        }
        assert!(has_pending_chat_signals(&db));
        let d2 = harvest_evolution_digest(&db, &jobs, &fitness).unwrap();
        assert_eq!(d2.cross_agent_systemic_frictions.len(), 1);
    }

    #[test]
    fn format_guide_clause_body_preserves_complete_commands_and_rejects_mid_command_truncation() {
        // 1. Real-world Maven offline command (~225 chars) fits cleanly under GUIDE_CLAUSE_MAX_CHARS (360)
        let mvn_clause = "cd folkcam-rablive-base && `\"/c/Program Files/JetBrains/IntelliJ IDEA 2026.1.2/plugins/maven/lib/maven3/bin/mvn\" -o -Daether.enhancedLocalRepository.trackingFilename=_none_ -pl ../modA,../modB test-compile -DskipTests`（去掉 -am 约 31s，禁 install）。";
        let ok = format_guide_clause_body(mvn_clause, GUIDE_CLAUSE_MAX_CHARS, true)
            .expect("maven clause fits within 360 chars");
        assert_eq!(ok, mvn_clause);
        assert_eq!(ok.matches('`').count() % 2, 0);

        // 2. Direct guide_clause (>360 chars) whose inline code span crosses limit is rejected instead of silently sliced
        let oversized_cmd = format!(
            "离线构建铁律：{} `mvn -o -Daether.enhancedLocalRepository.trackingFilename=_none_ -pl ../modA,../modB test-compile -DskipTests`",
            "说明文字".repeat(80)
        );
        let err = format_guide_clause_body(&oversized_cmd, GUIDE_CLAUSE_MAX_CHARS, true)
            .expect_err("must reject mid-command truncation for direct guide_clause");
        assert!(err.contains("inline command/code spans"));

        // 3. Mirror bullet (reject_broken_code=false) cuts cleanly before crossing backtick span with balanced backticks
        let mirror = format_guide_clause_body(&oversized_cmd, 100, false)
            .expect("mirror bullet trims cleanly");
        assert_eq!(mirror.matches('`').count() % 2, 0, "backticks must stay balanced: {mirror}");
        assert!(mirror.chars().count() <= 100);

        // 4. Plain prose (>360 chars, no code spans) cuts cleanly at Chinese sentence boundary
        let prose = format!("{}。{}", "这是第一条核心架构规范请务必遵守".repeat(18), "这是第二条补充说明".repeat(20));
        let trimmed = format_guide_clause_body(&prose, GUIDE_CLAUSE_MAX_CHARS, true)
            .expect("plain prose trims at sentence boundary");
        assert!(trimmed.ends_with('。'), "expected clean sentence end: {trimmed}");
        assert!(trimmed.chars().count() <= GUIDE_CLAUSE_MAX_CHARS);
    }

    #[test]
    fn scan_proactive_opportunities_surfaces_degraded_skills_from_telemetry() {
        let db = setup_test_db();
        let jobs = JobStore::from_shared(db.clone()).unwrap();
        let fitness = GeneStore::open(db.clone()).unwrap();
        let proposals = ProposalStore::open(db.clone()).unwrap();
        let now_ts = Utc::now().to_rfc3339();
        {
            let conn = db.lock().unwrap();
            conn.execute_batch(
                "CREATE TABLE IF NOT EXISTS skill_telemetry (
                    id INTEGER PRIMARY KEY AUTOINCREMENT,
                    agent_id TEXT NOT NULL,
                    session_id TEXT NOT NULL,
                    pack_id TEXT NOT NULL,
                    pack_version TEXT NOT NULL DEFAULT '',
                    skill_id TEXT NOT NULL,
                    variant_kind TEXT NOT NULL,
                    variant_key TEXT NOT NULL,
                    variant_sha256 TEXT NOT NULL,
                    canonical_model TEXT NOT NULL,
                    outcome TEXT NOT NULL,
                    tokens_used INTEGER NOT NULL DEFAULT 0,
                    latency_ms INTEGER NOT NULL DEFAULT 0,
                    created_at TEXT NOT NULL
                );",
            )
            .unwrap();
            // 1. Failing skill: 2/4 failed (50% >= 25%) -> MUST be surfaced
            for (i, outcome) in ["error", "ok", "failed", "ok"].into_iter().enumerate() {
                conn.execute(
                    "INSERT INTO skill_telemetry (agent_id, session_id, pack_id, skill_id, variant_kind, variant_key, variant_sha256, canonical_model, outcome, latency_ms, created_at)
                     VALUES ('dev', ?1, 'ops-pack', 'broken-deploy', 'base', 'base', 'sha', 'm', ?2, 12000, ?3)",
                    params![format!("s{i}"), outcome, now_ts],
                )
                .unwrap();
            }
            // 2. Healthy fast skill: 4/4 ok -> MUST NOT be surfaced
            for i in 0..4 {
                conn.execute(
                    "INSERT INTO skill_telemetry (agent_id, session_id, pack_id, skill_id, variant_kind, variant_key, variant_sha256, canonical_model, outcome, latency_ms, created_at)
                     VALUES ('dev', ?1, 'ops-pack', 'healthy-lint', 'base', 'base', 'sha', 'm', 'ok', 4000, ?2)",
                    params![format!("h{i}"), now_ts],
                )
                .unwrap();
            }
        }
        let digest = scan_proactive_opportunities(&db, &jobs, &fitness, &proposals).unwrap();
        assert!(digest.has_any_opportunity);
        assert_eq!(digest.degraded_skills.len(), 1);
        assert_eq!(digest.degraded_skills[0]["skill_id"], "broken-deploy");
        assert_eq!(digest.degraded_skills[0]["recommended_action"], "plugin_evolve");
    }
}
