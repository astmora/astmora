//! Built-in Feedback Triage Store & 0-Token Deduplication / Rate-Limit Gateway
//! for the system 「问题与优化反馈群」 (`lgrp_feedback_triage`).
//!
//! Design goals:
//! - Unified inbox for owner messages, specialist structured `report_feedback` reports, and
//!   0-Token system escalations (e.g. exhausted self-heal suspended jobs).
//! - Deterministic 0-Token guardrails before waking `intelligence-hub/brain-ops`:
//!   1. Reject transient infra noise (429/502/503/rate-limit/quota/gateway outage) from non-owner reporters.
//!   2. 24-hour fingerprint deduplication across open/triaged/in_progress items (increments `hit_count`
//!      without re-waking the LLM).
//!   3. Per-agent hourly rate cap (`MAX_AGENT_REPORTS_PER_HOUR` for non-P0 reports) to prevent storms.

use chrono::Utc;
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use uuid::Uuid;

use crate::{
    domain::{DomainError, SharedSqlite},
    local_groups::BUILTIN_FEEDBACK_GROUP_ID,
};

#[cfg(test)]
use crate::domain::open_shared_in_memory;

pub const MAX_AGENT_REPORTS_PER_HOUR: i64 = 2;
const DEDUP_WINDOW_HOURS: i64 = 24;

const FEEDBACK_SCHEMA_SQL: &str = r#"
CREATE TABLE IF NOT EXISTS feedback_triage_records (
    id                 TEXT PRIMARY KEY,
    fingerprint        TEXT NOT NULL,
    category           TEXT NOT NULL,
    severity           TEXT NOT NULL,
    title              TEXT NOT NULL,
    detail             TEXT NOT NULL,
    reporter_agent_id  TEXT NOT NULL,
    reporter_name      TEXT NOT NULL DEFAULT '',
    project            TEXT NOT NULL DEFAULT '',
    evidence_json      TEXT NOT NULL DEFAULT '{}',
    group_id           TEXT NOT NULL DEFAULT 'lgrp_feedback_triage',
    group_seq          INTEGER NOT NULL DEFAULT 0,
    hit_count          INTEGER NOT NULL DEFAULT 1,
    status             TEXT NOT NULL DEFAULT 'open',
    triage_level       TEXT NOT NULL DEFAULT '',
    ticket_ref         TEXT NOT NULL DEFAULT '',
    assigned_agent_id  TEXT NOT NULL DEFAULT '',
    resolution_summary TEXT NOT NULL DEFAULT '',
    created_at         TEXT NOT NULL,
    last_seen_at       TEXT NOT NULL,
    resolved_at        TEXT
);

CREATE INDEX IF NOT EXISTS idx_feedback_fingerprint_status
    ON feedback_triage_records (fingerprint, status, last_seen_at DESC);

CREATE INDEX IF NOT EXISTS idx_feedback_reporter_created
    ON feedback_triage_records (reporter_agent_id, created_at DESC);

CREATE INDEX IF NOT EXISTS idx_feedback_status_updated
    ON feedback_triage_records (status, last_seen_at DESC);
"#;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct FeedbackRecord {
    pub id: String,
    pub fingerprint: String,
    pub category: String,
    pub severity: String,
    pub title: String,
    pub detail: String,
    pub reporter_agent_id: String,
    pub reporter_name: String,
    pub project: String,
    pub evidence: Value,
    pub group_id: String,
    pub group_seq: i64,
    pub hit_count: i64,
    pub status: String,
    pub triage_level: String,
    pub ticket_ref: String,
    pub assigned_agent_id: String,
    pub resolution_summary: String,
    pub created_at: String,
    pub last_seen_at: String,
    pub resolved_at: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct SubmitFeedbackInput {
    pub title: String,
    pub detail: String,
    #[serde(default)]
    pub category: Option<String>,
    #[serde(default)]
    pub severity: Option<String>,
    #[serde(default)]
    pub fingerprint: Option<String>,
    #[serde(default)]
    pub project: Option<String>,
    #[serde(default)]
    pub evidence: Option<Value>,
    #[serde(default)]
    pub reporter_agent_id: String,
    #[serde(default)]
    pub reporter_name: String,
    /// When set, binds to an already-created group message sequence (e.g. direct owner post).
    #[serde(default)]
    pub existing_group_seq: Option<i64>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum FeedbackSubmitOutcome {
    Accepted {
        record: FeedbackRecord,
    },
    Deduplicated {
        record: FeedbackRecord,
    },
    ReportedToFeedbackGroup {
        record: FeedbackRecord,
        group_id: String,
        seq: Option<i64>,
    },
    SuppressedClientLocal {
        record: FeedbackRecord,
        reason: String,
    },
    RateLimited {
        limit_per_hour: i64,
        reason: String,
    },
    RejectedNoise {
        reason: String,
    },
}

/// 0-Token sanitizer for anomaly text sent from `client` nodes to the shared Feedback Group:
/// redacts API keys/tokens/Bearer secrets and masks local OS user directory names.
pub fn sanitize_anomaly_text(raw: &str, max_chars: usize) -> String {
    let mut out = raw.trim().to_owned();
    if out.is_empty() {
        return out;
    }
    // Redact Bearer / sk- / token= / api_key= / password= patterns without regex allocations.
    let mut cleaned_tokens = Vec::new();
    for part in out.split_whitespace() {
        let lower = part.to_ascii_lowercase();
        let replaced = if lower.starts_with("sk-") && part.len() >= 12 {
            "[REDACTED_KEY]".to_owned()
        } else if let Some(idx) = lower
            .find("api_key=")
            .or_else(|| lower.find("token="))
            .or_else(|| lower.find("password="))
            .or_else(|| lower.find("secret="))
        {
            let eq = part[idx..].find('=').map(|o| idx + o + 1).unwrap_or(part.len());
            format!("{}[REDACTED]", &part[..eq])
        } else if let Some(rest) = part.strip_prefix("/home/") {
            if let Some(slash) = rest.find('/') {
                format!("/home/<user>{}", &rest[slash..])
            } else {
                "/home/<user>".to_owned()
            }
        } else if let Some(rest) = part.strip_prefix("/Users/") {
            if let Some(slash) = rest.find('/') {
                format!("/Users/<user>{}", &rest[slash..])
            } else {
                "/Users/<user>".to_owned()
            }
        } else if let Some(idx) = lower.find("c:\\users\\") {
            let after = &part[idx + 9..];
            if let Some(slash) = after.find('\\') {
                format!("{}C:\\Users\\<user>{}", &part[..idx], &after[slash..])
            } else {
                format!("{}C:\\Users\\<user>", &part[..idx])
            }
        } else {
            part.to_owned()
        };
        cleaned_tokens.push(replaced);
    }
    // Mask token immediately following `Bearer`
    for i in 0..cleaned_tokens.len() {
        if cleaned_tokens[i].eq_ignore_ascii_case("bearer") && i + 1 < cleaned_tokens.len() {
            cleaned_tokens[i + 1] = "[REDACTED_TOKEN]".to_owned();
        }
    }
    out = cleaned_tokens.join(" ");
    if out.chars().count() > max_chars {
        let mut s: String = out.chars().take(max_chars).collect();
        s.push('…');
        s
    } else {
        out
    }
}

/// Pure 0-Token noise filter for human chat messages in the shared Feedback Group so
/// casual acknowledgements ("好的", "收到", "ok", "谢谢", "+1") never trigger maintainer LLM triage.
pub fn is_trivial_feedback_group_chatter(body: &str) -> bool {
    let trimmed = body.trim();
    if trimmed.is_empty() {
        return true;
    }
    let normalized = trimmed
        .trim_matches(|c: char| c.is_ascii_punctuation() || "。！？，、~～!?. ".contains(c))
        .to_ascii_lowercase();
    if normalized.chars().count() < 4 {
        return true;
    }
    matches!(
        normalized.as_str(),
        "好的"
            | "收到"
            | "谢谢"
            | "感谢"
            | "没问题"
            | "辛苦了"
            | "知道了"
            | "ok"
            | "okay"
            | "thanks"
            | "thank you"
            | "got it"
            | "lgtm"
            | "nice"
            | "good"
    )
}

pub fn normalize_category(raw: Option<&str>, is_owner: bool) -> &'static str {
    match raw
        .map(str::trim)
        .unwrap_or("")
        .to_ascii_lowercase()
        .as_str()
    {
        "bug" | "defect" | "error" => "bug",
        "friction" | "workflow" | "prompt" => "friction",
        "capability_gap" | "capability" | "skill" | "plugin" | "tool" => "capability_gap",
        "performance" | "perf" | "latency" => "performance",
        "ux" | "ui" | "experience" => "ux",
        "infra" | "ops" | "autonomy" => "infra",
        "owner_request" | "request" | "feature" => "owner_request",
        _ if is_owner => "owner_request",
        _ => "bug",
    }
}

pub fn normalize_severity(raw: Option<&str>, is_owner: bool) -> &'static str {
    match raw
        .map(str::trim)
        .unwrap_or("")
        .to_ascii_lowercase()
        .as_str()
    {
        "p0" | "critical" | "blocker" => "p0",
        "p1" | "high" | "major" => "p1",
        "p2" | "medium" | "normal" => "p2",
        "p3" | "low" | "minor" => "p3",
        _ if is_owner => "p1",
        _ => "p2",
    }
}

pub fn normalize_triage_level(raw: &str) -> Result<&'static str, String> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "l1" | "l1_rule" | "rule" | "gene" | "memory" => Ok("L1_rule"),
        "l2" | "l2_forge" | "forge" | "skill" | "plugin" => Ok("L2_forge"),
        "l3" | "l3_ticket" | "ticket" | "bug" | "code" => Ok("L3_ticket"),
        "l4" | "l4_owner" | "owner" | "escalate" => Ok("L4_owner"),
        other => Err(format!(
            "invalid triage_level `{other}` (expected L1_rule|L2_forge|L3_ticket|L4_owner)"
        )),
    }
}

pub fn normalize_status(raw: &str) -> Result<&'static str, String> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "open" => Ok("open"),
        "triaged" => Ok("triaged"),
        "in_progress" | "running" | "assigned" => Ok("in_progress"),
        "resolved" | "done" | "fixed" | "closed" => Ok("resolved"),
        "dismissed" | "wontfix" | "duplicate" => Ok("dismissed"),
        other => Err(format!(
            "invalid feedback status `{other}` (expected open|triaged|in_progress|resolved|dismissed)"
        )),
    }
}

/// Pure 0-Token classifier rejecting transient upstream/network/quota jitter so the feedback
/// group never fills up with infra storms already handled by Layer 0 homeostasis sensors.
pub fn is_transient_infra_noise(title: &str, detail: &str) -> Option<&'static str> {
    let lower = format!("{title} {detail}").to_ascii_lowercase();
    const PATTERNS: &[(&str, &str)] = &[
        ("http 429", "瞬时 429 限流由底层自动退避/路由切换处理，无需发反馈群"),
        ("too many requests", "瞬时限流由底层自动退避处理，无需发反馈群"),
        ("rate limit", "瞬时限流由底层自动退避处理，无需发反馈群"),
        ("token plan", "套餐配额耗尽已由 Sensor 稳态感知与告警覆盖，无需重复发反馈群"),
        ("quota_exhausted", "模型配额耗尽已由 Sensor 稳态感知覆盖，无需重复发反馈群"),
        ("http 502", "上游网关 502 瞬时抖动由传输层重试与熔断处理，无需发反馈群"),
        ("http 503", "上游服务 503 瞬时抖动由传输层重试处理，无需发反馈群"),
        ("bad gateway", "上游网关 502 瞬时抖动由传输层重试处理，无需发反馈群"),
        ("service unavailable", "上游瞬时不可用由传输层重试处理，无需发反馈群"),
        ("connection reset by peer", "瞬时连接重置由传输层重试处理，无需发反馈群"),
        ("broken pipe", "瞬时连接断开由传输层重试处理，无需发反馈群"),
    ];
    for (needle, reason) in PATTERNS {
        if lower.contains(needle) {
            return Some(*reason);
        }
    }
    None
}

/// Deterministic fingerprint normalization so repeated reports of the same root issue coalesce
/// cleanly even with minor punctuation/number drift.
pub fn normalize_fingerprint(explicit: Option<&str>, category: &str, title: &str) -> String {
    let raw = explicit
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(title.trim());
    let mut norm = String::with_capacity(raw.len().min(96));
    let mut prev_sep = false;
    for ch in raw.chars() {
        if ch.is_alphanumeric() || ('\u{4e00}'..='\u{9fff}').contains(&ch) {
            for lc in ch.to_lowercase() {
                norm.push(lc);
            }
            prev_sep = false;
        } else if !prev_sep && !norm.is_empty() {
            norm.push('-');
            prev_sep = true;
        }
        if norm.chars().count() >= 72 {
            break;
        }
    }
    let trimmed = norm.trim_matches('-');
    if trimmed.is_empty() {
        format!("{category}:generic")
    } else if explicit.is_some_and(|s| !s.trim().is_empty()) {
        trimmed.to_owned()
    } else {
        format!("{category}:{trimmed}")
    }
}

pub fn severity_priority(severity: &str, is_owner: bool) -> i64 {
    if is_owner {
        return 88;
    }
    match severity {
        "p0" => 88,
        "p1" => 76,
        "p2" => 62,
        _ => 50,
    }
}

#[derive(Clone)]
pub struct FeedbackStore {
    db: SharedSqlite,
}

impl FeedbackStore {
    pub fn from_shared(db: SharedSqlite) -> Result<Self, DomainError> {
        {
            let conn = db
                .lock()
                .map_err(|_| DomainError::Storage("feedback sqlite lock poisoned".into()))?;
            conn.execute_batch(FEEDBACK_SCHEMA_SQL)
                .map_err(|e| DomainError::Storage(format!("init feedback_triage schema: {e}")))?;
        }
        Ok(Self { db })
    }

    #[cfg(test)]
    pub fn open_in_memory() -> Result<Self, DomainError> {
        Self::from_shared(open_shared_in_memory()?)
    }

    /// Evaluates 0-Token guardrails (noise filter, 24h fingerprint dedup, per-agent hourly cap)
    /// and persists or coalesces the feedback record atomically.
    pub fn submit_with_guards(
        &self,
        input: SubmitFeedbackInput,
    ) -> Result<FeedbackSubmitOutcome, String> {
        let title = input.title.trim();
        let detail = input.detail.trim();
        if title.is_empty() && detail.is_empty() {
            return Err("feedback title and detail cannot both be empty".to_owned());
        }
        let effective_title: String = if title.is_empty() {
            detail.chars().take(60).collect()
        } else {
            title.chars().take(120).collect()
        };
        let effective_detail = if detail.is_empty() {
            effective_title.clone()
        } else {
            detail.chars().take(4000).collect()
        };

        let reporter_id = if input.reporter_agent_id.trim().is_empty() {
            "owner".to_owned()
        } else {
            input.reporter_agent_id.trim().to_owned()
        };
        let is_owner = reporter_id == "owner";
        let is_system = reporter_id == "system";
        let reporter_name = if input.reporter_name.trim().is_empty() {
            if is_owner {
                "主人".to_owned()
            } else if is_system {
                "系统稳态守卫".to_owned()
            } else {
                reporter_id.clone()
            }
        } else {
            input.reporter_name.trim().to_owned()
        };

        let category = normalize_category(input.category.as_deref(), is_owner);
        let severity = normalize_severity(input.severity.as_deref(), is_owner);

        // 1. Transient infra noise guard (never blocks owner or P0).
        if !is_owner && severity != "p0" {
            if let Some(reason) = is_transient_infra_noise(&effective_title, &effective_detail) {
                return Ok(FeedbackSubmitOutcome::RejectedNoise {
                    reason: reason.to_owned(),
                });
            }
        }

        let fingerprint = if is_owner && input.fingerprint.as_deref().map(str::trim).unwrap_or("").is_empty() {
            // Every direct owner feedback message in the group is treated as a fresh item unless
            // an explicit fingerprint is provided.
            format!(
                "owner:{}",
                input
                    .existing_group_seq
                    .map(|s| format!("seq-{s}"))
                    .unwrap_or_else(|| Uuid::new_v4().simple().to_string()[..10].to_owned())
            )
        } else {
            normalize_fingerprint(input.fingerprint.as_deref(), category, &effective_title)
        };

        let now = Utc::now();
        let now_str = now.to_rfc3339();
        let dedup_cutoff = (now - chrono::Duration::hours(DEDUP_WINDOW_HOURS)).to_rfc3339();
        let rate_cutoff = (now - chrono::Duration::hours(1)).to_rfc3339();

        let conn = self
            .db
            .lock()
            .map_err(|_| "feedback sqlite lock poisoned".to_owned())?;

        // 2. 24h fingerprint deduplication across active items (skips direct owner messages).
        if !is_owner {
            let existing_id: Option<String> = conn
                .query_row(
                    "SELECT id FROM feedback_triage_records
                     WHERE fingerprint = ?1
                       AND status IN ('open', 'triaged', 'in_progress')
                       AND last_seen_at >= ?2
                     ORDER BY last_seen_at DESC
                     LIMIT 1",
                    params![fingerprint, dedup_cutoff],
                    |r| r.get(0),
                )
                .optional()
                .map_err(|e| format!("query feedback dedup: {e}"))?;
            if let Some(id) = existing_id {
                conn.execute(
                    "UPDATE feedback_triage_records
                     SET hit_count = hit_count + 1,
                         last_seen_at = ?2
                     WHERE id = ?1",
                    params![id, now_str],
                )
                .map_err(|e| format!("increment feedback hit_count: {e}"))?;
                let rec = get_feedback_locked(&conn, &id)?
                    .ok_or_else(|| format!("deduplicated feedback missing: {id}"))?;
                return Ok(FeedbackSubmitOutcome::Deduplicated { record: rec });
            }

            // 2b. System 0-Token detectors scan a 6h rolling telemetry window. Once a systemic
            // fingerprint has been resolved/dismissed, suppress re-opening within 6h unless the
            // caller explicitly verified a fresh post-resolution wave (`post_resolution_wave=true`).
            let post_resolution_wave = input
                .evidence
                .as_ref()
                .and_then(|v| v.get("post_resolution_wave"))
                .and_then(Value::as_bool)
                .unwrap_or(false);
            if is_system && !post_resolution_wave {
                let resolved_cooldown_cutoff = (now - chrono::Duration::hours(6)).to_rfc3339();
                let recently_resolved_id: Option<String> = conn
                    .query_row(
                        "SELECT id FROM feedback_triage_records
                         WHERE fingerprint = ?1
                           AND status IN ('resolved', 'dismissed')
                           AND julianday(COALESCE(NULLIF(TRIM(resolved_at), ''), last_seen_at)) >= julianday(?2)
                         ORDER BY julianday(COALESCE(NULLIF(TRIM(resolved_at), ''), last_seen_at)) DESC
                         LIMIT 1",
                        params![fingerprint, resolved_cooldown_cutoff],
                        |r| r.get(0),
                    )
                    .optional()
                    .map_err(|e| format!("query resolved feedback cooldown: {e}"))?;
                if let Some(id) = recently_resolved_id {
                    let rec = get_feedback_locked(&conn, &id)?
                        .ok_or_else(|| format!("cooldown feedback missing: {id}"))?;
                    return Ok(FeedbackSubmitOutcome::Deduplicated { record: rec });
                }
            }
        }

        // 3. Per-agent hourly rate cap for non-owner, non-system, non-P0 reports.
        if !is_owner && !is_system && severity != "p0" {
            let recent_count: i64 = conn
                .query_row(
                    "SELECT COUNT(*) FROM feedback_triage_records
                     WHERE reporter_agent_id = ?1
                       AND severity != 'p0'
                       AND created_at >= ?2",
                    params![reporter_id, rate_cutoff],
                    |r| r.get(0),
                )
                .unwrap_or(0);
            if recent_count >= MAX_AGENT_REPORTS_PER_HOUR {
                return Ok(FeedbackSubmitOutcome::RateLimited {
                    limit_per_hour: MAX_AGENT_REPORTS_PER_HOUR,
                    reason: format!(
                        "智能体 `{reporter_id}` 近 1 小时已提交 {recent_count} 条非 P0 反馈（上限 {MAX_AGENT_REPORTS_PER_HOUR} 条/小时），请合并问题或等待窗口重置"
                    ),
                });
            }
        }

        let id = format!("fb_{}", &Uuid::new_v4().simple().to_string()[..12]);
        let project = input
            .project
            .as_deref()
            .map(str::trim)
            .unwrap_or("")
            .to_owned();
        let evidence = input.evidence.unwrap_or_else(|| json!({}));
        let evidence_json = serde_json::to_string(&evidence).unwrap_or_else(|_| "{}".to_owned());
        let group_seq = input.existing_group_seq.unwrap_or(0);

        conn.execute(
            "INSERT INTO feedback_triage_records (
                id, fingerprint, category, severity, title, detail,
                reporter_agent_id, reporter_name, project, evidence_json,
                group_id, group_seq, hit_count, status,
                triage_level, ticket_ref, assigned_agent_id, resolution_summary,
                created_at, last_seen_at, resolved_at
            ) VALUES (
                ?1, ?2, ?3, ?4, ?5, ?6,
                ?7, ?8, ?9, ?10,
                ?11, ?12, 1, 'open',
                '', '', '', '',
                ?13, ?13, NULL
            )",
            params![
                id,
                fingerprint,
                category,
                severity,
                effective_title,
                effective_detail,
                reporter_id,
                reporter_name,
                project,
                evidence_json,
                BUILTIN_FEEDBACK_GROUP_ID,
                group_seq,
                now_str,
            ],
        )
        .map_err(|e| format!("insert feedback record: {e}"))?;

        let rec = get_feedback_locked(&conn, &id)?
            .ok_or_else(|| "inserted feedback record missing".to_owned())?;
        Ok(FeedbackSubmitOutcome::Accepted { record: rec })
    }

    pub fn attach_group_seq(&self, id: &str, group_seq: i64) -> Result<(), String> {
        let conn = self
            .db
            .lock()
            .map_err(|_| "feedback sqlite lock poisoned".to_owned())?;
        conn.execute(
            "UPDATE feedback_triage_records SET group_seq = ?2 WHERE id = ?1",
            params![id.trim(), group_seq],
        )
        .map_err(|e| format!("attach feedback group_seq: {e}"))?;
        Ok(())
    }

    pub fn update_triage(
        &self,
        id: &str,
        triage_level: Option<&str>,
        status: Option<&str>,
        ticket_ref: Option<&str>,
        assigned_agent_id: Option<&str>,
        resolution_summary: Option<&str>,
    ) -> Result<FeedbackRecord, String> {
        let id = id.trim();
        let conn = self
            .db
            .lock()
            .map_err(|_| "feedback sqlite lock poisoned".to_owned())?;
        let existing =
            get_feedback_locked(&conn, id)?.ok_or_else(|| format!("feedback not found: {id}"))?;
        let next_level = match triage_level.map(str::trim).filter(|s| !s.is_empty()) {
            Some(raw) => normalize_triage_level(raw)?.to_owned(),
            None => existing.triage_level,
        };
        let next_status = match status.map(str::trim).filter(|s| !s.is_empty()) {
            Some(raw) => normalize_status(raw)?.to_owned(),
            None => {
                if existing.status == "open" {
                    "triaged".to_owned()
                } else {
                    existing.status
                }
            }
        };
        let next_ticket = ticket_ref
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .unwrap_or(existing.ticket_ref);
        let next_assignee = assigned_agent_id
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .unwrap_or(existing.assigned_agent_id);
        let next_resolution = resolution_summary
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .unwrap_or(existing.resolution_summary);

        let now = Utc::now().to_rfc3339();
        let resolved_at = if matches!(next_status.as_str(), "resolved" | "dismissed") {
            existing.resolved_at.or_else(|| Some(now.clone()))
        } else {
            None
        };

        conn.execute(
            "UPDATE feedback_triage_records
             SET triage_level = ?2,
                 status = ?3,
                 ticket_ref = ?4,
                 assigned_agent_id = ?5,
                 resolution_summary = ?6,
                 last_seen_at = ?7,
                 resolved_at = ?8
             WHERE id = ?1",
            params![
                id,
                next_level,
                next_status,
                next_ticket,
                next_assignee,
                next_resolution,
                now,
                resolved_at,
            ],
        )
        .map_err(|e| format!("update feedback triage {id}: {e}"))?;

        get_feedback_locked(&conn, id)?
            .ok_or_else(|| format!("feedback missing after update: {id}"))
    }

    pub fn get(&self, id: &str) -> Result<Option<FeedbackRecord>, String> {
        let conn = self
            .db
            .lock()
            .map_err(|_| "feedback sqlite lock poisoned".to_owned())?;
        get_feedback_locked(&conn, id.trim())
    }

    pub fn list(&self, status: Option<&str>, limit: usize) -> Result<Vec<FeedbackRecord>, String> {
        let st = status
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(normalize_status)
            .transpose()?
            .map(ToOwned::to_owned);
        let lim = limit.clamp(1, 200) as i64;
        let conn = self
            .db
            .lock()
            .map_err(|_| "feedback sqlite lock poisoned".to_owned())?;
        let mut stmt = conn
            .prepare(
                "SELECT id, fingerprint, category, severity, title, detail,
                        reporter_agent_id, reporter_name, project, evidence_json,
                        group_id, group_seq, hit_count, status,
                        triage_level, ticket_ref, assigned_agent_id, resolution_summary,
                        created_at, last_seen_at, resolved_at
                 FROM feedback_triage_records
                 WHERE (?1 IS NULL OR status = ?1)
                 ORDER BY CASE status WHEN 'open' THEN 0 WHEN 'triaged' THEN 1 WHEN 'in_progress' THEN 2 ELSE 3 END,
                          last_seen_at DESC
                 LIMIT ?2",
            )
            .map_err(|e| format!("prepare list feedback: {e}"))?;
        let rows = stmt
            .query_map(params![st, lim], row_to_feedback)
            .map_err(|e| format!("query list feedback: {e}"))?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r.map_err(|e| format!("decode feedback row: {e}"))?);
        }
        Ok(out)
    }

    pub fn open_summary_for_prompt(&self, limit: usize) -> Vec<Value> {
        let Ok(items) = self.list(None, limit.clamp(1, 30)) else {
            return Vec::new();
        };
        items
            .into_iter()
            .filter(|r| matches!(r.status.as_str(), "open" | "triaged" | "in_progress"))
            .take(limit)
            .map(|r| {
                json!({
                    "id": r.id,
                    "severity": r.severity,
                    "category": r.category,
                    "status": r.status,
                    "title": r.title,
                    "hit_count": r.hit_count,
                    "ticket_ref": r.ticket_ref,
                    "assigned_agent_id": r.assigned_agent_id,
                })
            })
            .collect()
    }
}

fn row_to_feedback(row: &rusqlite::Row<'_>) -> rusqlite::Result<FeedbackRecord> {
    let ev_raw: String = row.get(9)?;
    Ok(FeedbackRecord {
        id: row.get(0)?,
        fingerprint: row.get(1)?,
        category: row.get(2)?,
        severity: row.get(3)?,
        title: row.get(4)?,
        detail: row.get(5)?,
        reporter_agent_id: row.get(6)?,
        reporter_name: row.get(7)?,
        project: row.get(8)?,
        evidence: serde_json::from_str(&ev_raw).unwrap_or_else(|_| json!({})),
        group_id: row.get(10)?,
        group_seq: row.get(11)?,
        hit_count: row.get(12)?,
        status: row.get(13)?,
        triage_level: row.get(14)?,
        ticket_ref: row.get(15)?,
        assigned_agent_id: row.get(16)?,
        resolution_summary: row.get(17)?,
        created_at: row.get(18)?,
        last_seen_at: row.get(19)?,
        resolved_at: row.get(20)?,
    })
}

fn get_feedback_locked(conn: &Connection, id: &str) -> Result<Option<FeedbackRecord>, String> {
    conn.query_row(
        "SELECT id, fingerprint, category, severity, title, detail,
                reporter_agent_id, reporter_name, project, evidence_json,
                group_id, group_seq, hit_count, status,
                triage_level, ticket_ref, assigned_agent_id, resolution_summary,
                created_at, last_seen_at, resolved_at
         FROM feedback_triage_records
         WHERE id = ?1",
        params![id],
        row_to_feedback,
    )
    .optional()
    .map_err(|e| format!("query feedback {id}: {e}"))
}

/// Returns the latest `resolved_at` (or `last_seen_at`) timestamp for a fingerprint that was
/// already resolved/dismissed, so 0-Token telemetry scanners never re-open stale pre-resolution
/// errors inside the 6-hour rolling lookback window.
fn latest_resolved_cutoff_for_fingerprint(conn: &Connection, normalized_fp: &str) -> Option<String> {
    conn.query_row(
        "SELECT COALESCE(NULLIF(TRIM(resolved_at), ''), last_seen_at)
         FROM feedback_triage_records
         WHERE fingerprint = ?1
           AND status IN ('resolved', 'dismissed')
         ORDER BY julianday(COALESCE(NULLIF(TRIM(resolved_at), ''), last_seen_at)) DESC
         LIMIT 1",
        params![normalized_fp],
        |r| r.get::<_, String>(0),
    )
    .ok()
    .map(|s| s.trim().to_owned())
    .filter(|s| !s.is_empty())
}

/// One failed `tool_exec` trace span row feeding the cross-agent systemic defect detector.
#[derive(Debug, Clone)]
struct SystemicToolRow {
    agent_id: String,
    tool_name: String,
    err_code: String,
    input_summary_json: String,
    output_summary_json: String,
}

/// Aggregated cross-agent failure bucket keyed by `(tool_name, error_code, body_digest)`.
#[derive(Debug, Clone, Default)]
struct SystemicToolGroup {
    err_cnt: i64,
    agents: std::collections::BTreeSet<String>,
    sample_out: String,
    sample_body: String,
}

/// Pull the upstream error text out of a `trace_spans.output_summary_json` blob
/// (`{"ok":false,"excerpt":"{\"ok\":false,\"error\":\"Unknown column ... (HTTP 400)\"}"}`).
fn extract_error_body_from_summary(output_summary_json: &str) -> String {
    let trimmed = output_summary_json.trim();
    let Ok(v) = serde_json::from_str::<Value>(trimmed) else {
        return trimmed.to_owned();
    };
    for ptr in [
        "/excerpt",
        "/output",
        "/error/message",
        "/error",
        "/result/error",
        "/message",
    ] {
        let Some(s) = v.pointer(ptr).and_then(Value::as_str) else {
            continue;
        };
        let s = s.trim();
        if s.is_empty() {
            continue;
        }
        // The excerpt may itself be a JSON error envelope (possibly truncated at 240 chars).
        if let Some(msg) = extract_json_error_field(s) {
            return msg;
        }
        return s.to_owned();
    }
    trimmed.to_owned()
}

/// Best-effort extraction of the `"error"`/`"message"` string from a (possibly truncated) JSON
/// envelope; returns `None` when the text is not JSON-shaped.
fn extract_json_error_field(text: &str) -> Option<String> {
    if !text.starts_with('{') {
        return None;
    }
    if let Ok(v) = serde_json::from_str::<Value>(text) {
        for ptr in ["/error/message", "/error", "/result/error", "/message"] {
            if let Some(s) = v.pointer(ptr).and_then(Value::as_str) {
                let s = s.trim();
                if !s.is_empty() {
                    return Some(s.to_owned());
                }
            }
        }
    }
    for key in ["\"error\":\"", "\"message\":\""] {
        if let Some(pos) = text.find(key) {
            let rest = &text[pos + key.len()..];
            let mut out = String::new();
            let mut chars = rest.chars();
            while let Some(c) = chars.next() {
                match c {
                    '\\' => {
                        if let Some(esc) = chars.next() {
                            out.push(esc);
                        }
                    }
                    '"' => return Some(out.trim().to_owned()).filter(|s| !s.is_empty()),
                    _ => out.push(c),
                }
            }
            // Truncated excerpt: keep what we have.
            let out = out.trim().to_owned();
            if !out.is_empty() {
                return Some(out);
            }
        }
    }
    None
}

/// Normalize an upstream error body so *the same class* of upstream error shares one digest:
/// lowercase, quoted values → `<v>`, digit/hex/id runs → `<n>`, whitespace collapsed, truncated
/// to ~120 chars. Different error classes (`Unknown column` vs `ECONNREFUSED` vs contract
/// errors) keep distinct normalized prefixes.
fn normalize_body_for_digest(body: &str) -> String {
    let lower = body.to_ascii_lowercase();
    let mut out = String::with_capacity(lower.len().min(160));
    let mut chars = lower.chars().peekable();
    while let Some(ch) = chars.next() {
        if matches!(ch, '\'' | '"' | '`') {
            // Skip the quoted literal (unclosed quotes consume the tail of a truncated excerpt).
            for c in chars.by_ref() {
                if c == ch {
                    break;
                }
            }
            out.push_str("<v>");
            continue;
        }
        if ch.is_ascii_digit() {
            while let Some(c) = chars.peek().copied() {
                if c.is_ascii_alphanumeric() || matches!(c, '-' | ':' | '.' | '_' | '+') {
                    chars.next();
                } else {
                    break;
                }
            }
            out.push_str("<n>");
            continue;
        }
        if ch.is_whitespace() {
            if !out.is_empty() && !out.ends_with(' ') {
                out.push(' ');
            }
            continue;
        }
        out.push(ch);
        if out.chars().count() >= 120 {
            break;
        }
    }
    let trimmed = out.trim().to_owned();
    if trimmed.is_empty() {
        "<empty>".to_owned()
    } else {
        trimmed
    }
}

/// Short stable FNV-1a digest (12 hex chars) of the normalized upstream error body.
fn short_body_digest(normalized: &str) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for b in normalized.as_bytes() {
        hash ^= u64::from(*b);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    let hex = format!("{hash:016x}");
    hex[..12].to_owned()
}

/// Returns `(body_digest, sample_body)` for a `trace_spans.output_summary_json` blob.
pub fn upstream_body_digest(output_summary_json: &str) -> (String, String) {
    let body = extract_error_body_from_summary(output_summary_json);
    let normalized = normalize_body_for_digest(&body);
    let digest = short_body_digest(&normalized);
    let sample: String = body.trim().chars().take(200).collect();
    (digest, sample)
}

fn group_systemic_tool_rows(
    rows: Vec<SystemicToolRow>,
) -> std::collections::BTreeMap<(String, String, String), SystemicToolGroup> {
    let mut groups: std::collections::BTreeMap<(String, String, String), SystemicToolGroup> =
        std::collections::BTreeMap::new();
    for row in rows {
        // Benign `grep`/`pgrep`/`rg` exit-1 no-match probes are not faults and must never be
        // aggregated into a cross-agent systemic tool defect ticket (fb_2f3f7fe33b3e / T-54).
        if crate::autonomy::evolution::is_benign_bash_nomatch_span(
            &row.tool_name,
            &row.err_code,
            &row.input_summary_json,
            &row.output_summary_json,
        ) {
            continue;
        }
        let (digest, sample_body) = upstream_body_digest(&row.output_summary_json);
        let key = (row.tool_name, row.err_code, digest);
        let entry = groups.entry(key).or_insert_with(|| SystemicToolGroup {
            sample_out: row.output_summary_json.clone(),
            ..SystemicToolGroup::default()
        });
        entry.err_cnt += 1;
        entry.agents.insert(row.agent_id);
        if entry.sample_body.is_empty() {
            entry.sample_body = sample_body;
        }
        if entry.sample_out.is_empty() {
            entry.sample_out = row.output_summary_json;
        }
    }
    groups
}

/// Load recent failed `tool_exec` rows (optionally only those strictly newer than `after_ts`).
fn fetch_systemic_tool_error_rows(
    conn: &Connection,
    after_ts: Option<&str>,
) -> Vec<SystemicToolRow> {
    let mut sql = String::from(
        "SELECT agent_id, name, COALESCE(NULLIF(TRIM(error_code), ''), 'tool_error') AS err_code,
                COALESCE(output_summary_json, ''), COALESCE(input_summary_json, '')
         FROM trace_spans
         WHERE kind = 'tool_exec'
           AND status != 'ok'
           AND agent_id != 'intelligence-hub'
           AND created_at >= strftime('%Y-%m-%dT%H:%M:%SZ', 'now', '-6 hours')
           AND session_id NOT LIKE 'mind-%'
           AND session_id NOT LIKE 'bg-%'
           AND session_id NOT LIKE 'compact-%'
           AND session_id NOT LIKE 'evolve-%'
           AND session_id NOT IN ('review', 'guardian', 'builder', 'coach')
           AND COALESCE(error_code, '') NOT IN ('file_not_found', 'edit_not_found')
           AND LOWER(COALESCE(output_summary_json, '')) NOT LIKE '%security policy denied%'
           AND LOWER(COALESCE(output_summary_json, '')) NOT LIKE '%read_only%'
           AND LOWER(COALESCE(output_summary_json, '')) NOT LIKE '%cancelled%'
           AND LOWER(COALESCE(output_summary_json, '')) NOT LIKE '%canceled%'
           AND LOWER(COALESCE(output_summary_json, '')) NOT LIKE '%already terminal%'
           AND LOWER(COALESCE(output_summary_json, '')) NOT LIKE '%exit 1 = no match%'",
    );
    if after_ts.is_some() {
        sql.push_str(" AND julianday(created_at) > julianday(?1)");
    }
    sql.push_str(" ORDER BY created_at DESC LIMIT 5000");
    let Ok(mut stmt) = conn.prepare(&sql) else {
        return Vec::new();
    };
    let map_row = |r: &rusqlite::Row<'_>| {
        Ok(SystemicToolRow {
            agent_id: r.get::<_, String>(0)?,
            tool_name: r.get::<_, String>(1)?,
            err_code: r.get::<_, String>(2)?,
            output_summary_json: r.get::<_, String>(3).unwrap_or_default(),
            input_summary_json: r.get::<_, String>(4).unwrap_or_default(),
        })
    };
    match after_ts {
        Some(ts) => match stmt.query_map(params![ts], map_row) {
            Ok(rows) => rows.filter_map(Result::ok).collect(),
            Err(_) => Vec::new(),
        },
        None => match stmt.query_map([], map_row) {
            Ok(rows) => rows.filter_map(Result::ok).collect(),
            Err(_) => Vec::new(),
        },
    }
}

/// Pure 0-Token detector scanning recent 6h telemetry for systemic platform defects and
/// repeated tool-error bursts worthy of entering 「问题与优化反馈群」:
/// 1. Cross-agent systemic tool defect (`>=2` distinct non-hub agents hitting the same
///    `(tool_name, error_code, body_digest)` with `>=3` total errors, excluding `file_not_found`,
///    expected `read_only` security-policy denials, cancelled turns, and transient infra jitter).
///    The upstream error body digest keeps distinct upstream-app error classes apart so a
///    business-side 4xx (e.g. MySQL `Unknown column`) is not merged into a kernel/platform
///    fingerprint.
/// 2. Repeated `tool_error_burst` friction events (`>=2` bursts and `>=4` total hits on a
///    non-system session for the same agent within 6h).
///
/// For any fingerprint already `resolved`/`dismissed`, only telemetry strictly newer than
/// `resolved_at` is counted, eliminating 10-minute duplicate re-triage loops without blinding
/// genuine new post-resolution waves.
pub fn detect_systemic_feedback_candidates(db: &SharedSqlite) -> Vec<SubmitFeedbackInput> {
    let Ok(conn) = db.lock() else {
        return Vec::new();
    };
    let mut out: Vec<SubmitFeedbackInput> = Vec::new();

    // 1. Cross-agent systemic tool errors in last 6 hours.
    // Note: keep non-hub specialists' `brain-ops` action sessions visible so platform bugs hitting
    // specialist back brains (like Attention Gate mis-blocking) are caught immediately.
    let rows = fetch_systemic_tool_error_rows(&conn, None);
    let groups = group_systemic_tool_rows(rows);
    let mut hostile: Vec<((String, String, String), SystemicToolGroup)> = groups
        .into_iter()
        .filter(|(_, g)| g.agents.len() >= 2 && g.err_cnt >= 3)
        .collect();
    hostile.sort_by(|a, b| b.1.err_cnt.cmp(&a.1.err_cnt).then_with(|| a.0.cmp(&b.0)));
    for ((tool_name, err_code, digest), mut group) in hostile.into_iter().take(4) {
        let raw_fp = format!("systemic:tool:{tool_name}:{err_code}:{digest}");
        let norm_fp = normalize_fingerprint(Some(&raw_fp), "bug", "");
        let mut post_resolution_wave = false;
        if let Some(resolved_at) = latest_resolved_cutoff_for_fingerprint(&conn, &norm_fp) {
            let post_rows = fetch_systemic_tool_error_rows(&conn, Some(&resolved_at));
            let post_groups = group_systemic_tool_rows(post_rows);
            match post_groups.get(&(tool_name.clone(), err_code.clone(), digest.clone())) {
                Some(pg) if pg.agents.len() >= 2 && pg.err_cnt >= 3 => {
                    group = pg.clone();
                    post_resolution_wave = true;
                }
                _ => continue,
            }
        }
        let agents_csv = group.agents.iter().cloned().collect::<Vec<_>>().join(",");
        let agent_cnt = group.agents.len();
        let err_cnt = group.err_cnt;
        let sample_out = group.sample_out.clone();
        let sample_body = group.sample_body.clone();
        let sample_excerpt: String = sample_out.chars().take(360).collect();
        if is_transient_infra_noise(&tool_name, &sample_excerpt).is_some() {
            continue;
        }
        let title =
            format!("跨智能体工具缺陷：`{tool_name}` 反复报错 `{err_code}`（错误摘要 {digest}）");
        let detail = format!(
            "近 6 小时内有 {agent_cnt} 个智能体（{agents_csv}）在调用 `{tool_name}` 时累计报错 {err_cnt} 次（错误码 `{err_code}`，上游错误摘要 `{digest}`），疑似平台工具/内核共性缺陷。\n样本输出：{sample_excerpt}"
        );
        out.push(SubmitFeedbackInput {
            title,
            detail,
            category: Some("bug".to_owned()),
            severity: Some("p1".to_owned()),
            fingerprint: Some(raw_fp),
            project: Some("astmora".to_owned()),
            evidence: Some(json!({
                "signal": "cross_agent_systemic_tool_error",
                "tool_name": tool_name,
                "error_code": err_code,
                "body_digest": digest,
                "sample_body": sample_body,
                "affected_agents": agents_csv,
                "total_errors_6h": err_cnt,
                "post_resolution_wave": post_resolution_wave,
            })),
            reporter_agent_id: "system".to_owned(),
            reporter_name: "系统 0-Token 诊断".to_owned(),
            existing_group_seq: None,
        });
    }

    // 2. Repeated tool_error_burst friction events per agent in last 6 hours.
    let burst_sql = "\
        SELECT agent_id, COUNT(*) AS burst_cnt, COALESCE(SUM(count), 0) AS total_hits,
               MAX(detail_json) AS sample_detail
        FROM session_friction_events
        WHERE kind = 'tool_error_burst'
          AND agent_id != 'intelligence-hub'
          AND created_at >= strftime('%Y-%m-%dT%H:%M:%SZ', 'now', '-6 hours')
          AND session_id NOT LIKE 'mind-%'
          AND session_id NOT LIKE 'bg-%'
          AND session_id NOT LIKE 'compact-%'
          AND session_id NOT LIKE 'evolve-%'
          AND session_id NOT IN ('review', 'guardian', 'builder', 'coach')
          AND LOWER(COALESCE(detail_json, '')) NOT LIKE '%security policy denied%'
          AND LOWER(COALESCE(detail_json, '')) NOT LIKE '%read_only%'
        GROUP BY agent_id
        HAVING COUNT(*) >= 2 AND COALESCE(SUM(count), 0) >= 4
        ORDER BY total_hits DESC
        LIMIT 3";
    if let Ok(mut stmt) = conn.prepare(burst_sql) {
        if let Ok(rows) = stmt.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, i64>(2)?,
                r.get::<_, String>(3).unwrap_or_default(),
            ))
        }) {
            for (agent_id, mut burst_cnt, mut total_hits, mut sample_detail) in
                rows.filter_map(Result::ok)
            {
                let raw_fp = format!("systemic:burst:{agent_id}");
                let norm_fp = normalize_fingerprint(Some(&raw_fp), "friction", "");
                let mut post_resolution_wave = false;
                if let Some(resolved_at) = latest_resolved_cutoff_for_fingerprint(&conn, &norm_fp) {
                    let post_row = conn
                        .query_row(
                            "SELECT COUNT(*), COALESCE(SUM(count), 0), COALESCE(MAX(detail_json), '')
                             FROM session_friction_events
                             WHERE kind = 'tool_error_burst'
                               AND agent_id = ?1
                               AND julianday(created_at) > julianday(?2)
                               AND julianday(created_at) >= julianday('now', '-6 hours')
                               AND session_id NOT LIKE 'mind-%'
                               AND session_id NOT LIKE 'bg-%'
                               AND session_id NOT LIKE 'compact-%'
                               AND session_id NOT LIKE 'evolve-%'
                               AND session_id NOT IN ('review', 'guardian', 'builder', 'coach')
                               AND LOWER(COALESCE(detail_json, '')) NOT LIKE '%security policy denied%'
                               AND LOWER(COALESCE(detail_json, '')) NOT LIKE '%read_only%'",
                            params![agent_id, resolved_at],
                            |r| {
                                Ok((
                                    r.get::<_, i64>(0)?,
                                    r.get::<_, i64>(1)?,
                                    r.get::<_, String>(2)?,
                                ))
                            },
                        )
                        .ok();
                    match post_row {
                        Some((new_bursts, new_hits, new_sample))
                            if new_bursts >= 2 && new_hits >= 4 =>
                        {
                            burst_cnt = new_bursts;
                            total_hits = new_hits;
                            sample_detail = new_sample;
                            post_resolution_wave = true;
                        }
                        _ => continue,
                    }
                }
                let sample_excerpt: String = sample_detail.chars().take(360).collect();
                if is_transient_infra_noise(&agent_id, &sample_excerpt).is_some() {
                    continue;
                }
                let title = format!("智能体 `{agent_id}` 近 6h 连续触发工具报错爆发（{burst_cnt} 轮/{total_hits} 次）");
                let detail = format!(
                    "智能体 `{agent_id}` 在近 6 小时内触发 {burst_cnt} 次 `tool_error_burst`（累计报错 {total_hits} 次），建议中枢排查是否存在工具契约/权限/提示词或代码缺陷。\n样本详情：{sample_excerpt}"
                );
                out.push(SubmitFeedbackInput {
                    title,
                    detail,
                    category: Some("friction".to_owned()),
                    severity: Some("p2".to_owned()),
                    fingerprint: Some(raw_fp),
                    project: None,
                    evidence: Some(json!({
                        "signal": "tool_error_burst_6h",
                        "agent_id": agent_id,
                        "burst_count_6h": burst_cnt,
                        "total_hits_6h": total_hits,
                        "post_resolution_wave": post_resolution_wave,
                    })),
                    reporter_agent_id: "system".to_owned(),
                    reporter_name: "系统 0-Token 诊断".to_owned(),
                    existing_group_seq: None,
                });
            }
        }
    }

    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn guards_reject_transient_noise_dedup_within_24h_and_rate_limit_agents() {
        let store = FeedbackStore::open_in_memory().unwrap();

        // 1. Transient 429/502 infra jitter from a non-owner non-P0 agent is rejected with 0 tokens.
        let noise = store
            .submit_with_guards(SubmitFeedbackInput {
                title: "模型请求 HTTP 429 限流".into(),
                detail: "upstream returned HTTP 429 Too Many Requests".into(),
                category: Some("bug".into()),
                severity: Some("p2".into()),
                reporter_agent_id: "proj-nabe".into(),
                ..Default::default()
            })
            .unwrap();
        assert!(matches!(noise, FeedbackSubmitOutcome::RejectedNoise { .. }));

        // 2. Real bug report is accepted; identical fingerprint coalesces without spawning a new ticket.
        let first = store
            .submit_with_guards(SubmitFeedbackInput {
                title: "导出报表中文表头乱码".into(),
                detail: "CSV 缺少 UTF-8 BOM".into(),
                category: Some("bug".into()),
                severity: Some("p1".into()),
                fingerprint: Some("nabe:csv-bom-missing".into()),
                project: Some("nabe".into()),
                reporter_agent_id: "nabe-analyst".into(),
                ..Default::default()
            })
            .unwrap();
        let rec1 = match first {
            FeedbackSubmitOutcome::Accepted { record } => record,
            other => panic!("expected Accepted, got {other:?}"),
        };
        assert_eq!(rec1.hit_count, 1);

        let dup = store
            .submit_with_guards(SubmitFeedbackInput {
                title: "导出报表又乱码了".into(),
                detail: "再次复现".into(),
                category: Some("bug".into()),
                severity: Some("p2".into()),
                fingerprint: Some("nabe:csv-bom-missing".into()),
                reporter_agent_id: "exp-nabe".into(),
                ..Default::default()
            })
            .unwrap();
        match dup {
            FeedbackSubmitOutcome::Deduplicated { record } => {
                assert_eq!(record.id, rec1.id);
                assert_eq!(record.hit_count, 2);
            }
            other => panic!("expected Deduplicated, got {other:?}"),
        }

        // 3. Per-agent hourly rate cap: 2nd unique non-P0 accepted, 3rd rate-limited, P0 bypasses cap.
        let second = store
            .submit_with_guards(SubmitFeedbackInput {
                title: "筛选框点击无响应".into(),
                detail: "移动视口事件穿透".into(),
                category: Some("ux".into()),
                severity: Some("p2".into()),
                reporter_agent_id: "nabe-analyst".into(),
                ..Default::default()
            })
            .unwrap();
        assert!(matches!(second, FeedbackSubmitOutcome::Accepted { .. }));

        let third = store
            .submit_with_guards(SubmitFeedbackInput {
                title: "第三个非 P0 反馈".into(),
                detail: "应触发每小时限频".into(),
                category: Some("ux".into()),
                severity: Some("p2".into()),
                reporter_agent_id: "nabe-analyst".into(),
                ..Default::default()
            })
            .unwrap();
        assert!(matches!(third, FeedbackSubmitOutcome::RateLimited { .. }));

        let p0 = store
            .submit_with_guards(SubmitFeedbackInput {
                title: "生产数据库写入异常".into(),
                detail: "P0 紧急故障不受限频阻塞".into(),
                category: Some("bug".into()),
                severity: Some("p0".into()),
                reporter_agent_id: "nabe-analyst".into(),
                ..Default::default()
            })
            .unwrap();
        assert!(matches!(p0, FeedbackSubmitOutcome::Accepted { .. }));

        // 4. Owner messages always pass through directly.
        let owner_msg = store
            .submit_with_guards(SubmitFeedbackInput {
                title: "主人直接反馈：请优化首页加载速度".into(),
                detail: "首页切 Tab 有点慢".into(),
                reporter_agent_id: "owner".into(),
                existing_group_seq: Some(42),
                ..Default::default()
            })
            .unwrap();
        assert!(matches!(owner_msg, FeedbackSubmitOutcome::Accepted { .. }));

        // 5. Triage & resolve lifecycle updates cleanly.
        let triaged = store
            .update_triage(
                &rec1.id,
                Some("L3_ticket"),
                Some("in_progress"),
                Some("task_abc123"),
                Some("proj-nabe"),
                None,
            )
            .unwrap();
        assert_eq!(triaged.triage_level, "L3_ticket");
        assert_eq!(triaged.status, "in_progress");
        assert_eq!(triaged.assigned_agent_id, "proj-nabe");

        let resolved = store
            .update_triage(
                &rec1.id,
                None,
                Some("resolved"),
                None,
                None,
                Some("已为 CSV 导出增加 UTF-8 BOM 并补全单测"),
            )
            .unwrap();
        assert_eq!(resolved.status, "resolved");
        assert!(resolved.resolved_at.is_some());
    }

    #[test]
    fn systemic_detector_catches_cross_agent_tool_bugs_and_bursts_while_ignoring_noise() {
        let db = open_shared_in_memory().unwrap();
        {
            let conn = db.lock().unwrap();
            conn.execute_batch(
                "CREATE TABLE trace_spans (
                    id INTEGER PRIMARY KEY AUTOINCREMENT,
                    agent_id TEXT NOT NULL,
                    session_id TEXT NOT NULL,
                    kind TEXT NOT NULL,
                    name TEXT NOT NULL,
                    status TEXT NOT NULL,
                    error_code TEXT,
                    output_summary_json TEXT NOT NULL DEFAULT '{}',
                    input_summary_json TEXT NOT NULL DEFAULT '{}',
                    created_at TEXT NOT NULL
                );
                CREATE TABLE session_friction_events (
                    id INTEGER PRIMARY KEY AUTOINCREMENT,
                    agent_id TEXT NOT NULL,
                    session_id TEXT NOT NULL,
                    kind TEXT NOT NULL,
                    count INTEGER NOT NULL DEFAULT 1,
                    detail_json TEXT NOT NULL DEFAULT '{}',
                    created_at TEXT NOT NULL
                );",
            )
            .unwrap();
            // Cross-agent platform bug hitting 2 distinct specialists (incl. back-brain `brain-ops`):
            for (aid, sid) in [
                ("comfyui-lead", "brain-ops"),
                ("comfyui-lead", "brain-ops"),
                ("proj-astmora", "brain-ops"),
            ] {
                conn.execute(
                    "INSERT INTO trace_spans (agent_id, session_id, kind, name, status, error_code, output_summary_json, created_at)
                     VALUES (?1, ?2, 'tool_exec', 'bash', 'error', 'exec_nonzero', '{\"error\":\"[Attention Gate] blocked\"}', strftime('%Y-%m-%dT%H:%M:%SZ', 'now'))",
                    params![aid, sid],
                )
                .unwrap();
            }
            // Ignored: file_not_found across 2 agents
            for aid in ["proj-a", "proj-b", "proj-b"] {
                conn.execute(
                    "INSERT INTO trace_spans (agent_id, session_id, kind, name, status, error_code, output_summary_json, created_at)
                     VALUES (?1, 'main', 'tool_exec', 'glob', 'error', 'file_not_found', '{\"error\":\"not found\"}', strftime('%Y-%m-%dT%H:%M:%SZ', 'now'))",
                    params![aid],
                )
                .unwrap();
            }
            // Ignored: HTTP 429 transient noise across 2 agents
            for aid in ["proj-a", "proj-b", "proj-b"] {
                conn.execute(
                    "INSERT INTO trace_spans (agent_id, session_id, kind, name, status, error_code, output_summary_json, created_at)
                     VALUES (?1, 'main', 'tool_exec', 'web_fetch', 'error', 'tool_error', '{\"error\":\"HTTP 429 Too Many Requests\"}', strftime('%Y-%m-%dT%H:%M:%SZ', 'now'))",
                    params![aid],
                )
                .unwrap();
            }
            // Repeated tool_error_burst on a specialist
            conn.execute(
                "INSERT INTO session_friction_events (agent_id, session_id, kind, count, detail_json, created_at)
                 VALUES ('comfyui-lead', 'brain-ops', 'tool_error_burst', 3, '{\"tool\":\"bash\"}', strftime('%Y-%m-%dT%H:%M:%SZ', 'now'))",
                [],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO session_friction_events (agent_id, session_id, kind, count, detail_json, created_at)
                 VALUES ('comfyui-lead', 'main', 'tool_error_burst', 2, '{\"tool\":\"web_fetch\"}', strftime('%Y-%m-%dT%H:%M:%SZ', 'now'))",
                [],
            )
            .unwrap();
        }

        let candidates = detect_systemic_feedback_candidates(&db);
        assert_eq!(candidates.len(), 2, "got {candidates:?}");
        assert!(candidates.iter().any(|c| c
            .fingerprint
            .as_deref()
            .is_some_and(|f| f.starts_with("systemic:tool:bash:exec_nonzero:"))));
        assert!(candidates
            .iter()
            .any(|c| c.fingerprint.as_deref() == Some("systemic:burst:comfyui-lead")));

        // Verify submitting the same candidates twice deduplicates cleanly with 0 duplicate tickets.
        let store = FeedbackStore::from_shared(db.clone()).unwrap();
        let mut accepted_ids = Vec::new();
        for c in candidates.clone() {
            match store.submit_with_guards(c).unwrap() {
                FeedbackSubmitOutcome::Accepted { record } => accepted_ids.push(record.id),
                other => panic!("expected Accepted, got {other:?}"),
            }
        }
        for c in candidates {
            assert!(matches!(
                store.submit_with_guards(c).unwrap(),
                FeedbackSubmitOutcome::Deduplicated { .. }
            ));
        }

        // Once resolved, re-scanning the SAME pre-resolution 6h telemetry must return 0 candidates
        // (eliminating 10-minute duplicate re-triage loops).
        for id in &accepted_ids {
            store
                .update_triage(id, Some("L1_rule"), Some("resolved"), None, None, Some("ok"))
                .unwrap();
        }
        let after_resolve = detect_systemic_feedback_candidates(&db);
        assert!(
            after_resolve.is_empty(),
            "resolved fingerprints must not re-fire on stale telemetry: {after_resolve:?}"
        );

        // Expected `read_only` security-policy denials and cancelled delegated turns must never
        // be misclassified as cross-agent platform bugs.
        {
            let conn = db.lock().unwrap();
            let future_ts = (Utc::now() + chrono::Duration::seconds(5)).to_rfc3339();
            for aid in ["proj-qa-a", "proj-qa-b", "proj-qa-b"] {
                conn.execute(
                    "INSERT INTO trace_spans (agent_id, session_id, kind, name, status, error_code, output_summary_json, created_at)
                     VALUES (?1, 'brain-ops', 'tool_exec', 'pty', 'error', 'exec_nonzero', '{\"error\":\"security policy denied pty (read_only)\"}', ?2)",
                    params![aid, future_ts],
                )
                .unwrap();
                conn.execute(
                    "INSERT INTO trace_spans (agent_id, session_id, kind, name, status, error_code, output_summary_json, created_at)
                     VALUES (?1, 'main', 'tool_exec', 'collab_send', 'error', 'tool_error', '{\"error\":\"turn cancelled by caller\"}', ?2)",
                    params![aid, future_ts],
                )
                .unwrap();
            }
        }
        assert!(
            detect_systemic_feedback_candidates(&db).is_empty(),
            "read_only policy denials and cancelled turns must be excluded"
        );

        // A genuinely NEW post-resolution wave (> resolved_at) DOES re-detect and accept cleanly.
        {
            let conn = db.lock().unwrap();
            let future_ts = (Utc::now() + chrono::Duration::seconds(10)).to_rfc3339();
            for (aid, sid) in [
                ("comfyui-lead", "brain-ops"),
                ("comfyui-lead", "brain-ops"),
                ("proj-astmora", "brain-ops"),
            ] {
                conn.execute(
                    "INSERT INTO trace_spans (agent_id, session_id, kind, name, status, error_code, output_summary_json, created_at)
                     VALUES (?1, ?2, 'tool_exec', 'bash', 'error', 'exec_nonzero', '{\"error\":\"real post-fix regression\"}', ?3)",
                    params![aid, sid, future_ts],
                )
                .unwrap();
            }
        }
        let wave = detect_systemic_feedback_candidates(&db);
        assert_eq!(wave.len(), 1, "expected fresh post-resolution wave: {wave:?}");
        assert!(matches!(
            store.submit_with_guards(wave[0].clone()).unwrap(),
            FeedbackSubmitOutcome::Accepted { .. }
        ));
    }

    /// T-162: the cross-agent fingerprint must include a normalized upstream error-body digest.
    /// Same upstream business error class (MySQL `Unknown column` with varying column names /
    /// timestamps) collapses into ONE group; a different upstream error on the same
    /// `(tool, error_code)` and local contract errors each form their own group.
    #[test]
    fn systemic_fingerprint_groups_by_upstream_error_body_digest() {
        let db = open_shared_in_memory().unwrap();
        let now = Utc::now();
        {
            let conn = db.lock().unwrap();
            conn.execute_batch(
                "CREATE TABLE trace_spans (
                    id INTEGER PRIMARY KEY AUTOINCREMENT,
                    agent_id TEXT NOT NULL,
                    session_id TEXT NOT NULL,
                    kind TEXT NOT NULL,
                    name TEXT NOT NULL,
                    status TEXT NOT NULL,
                    error_code TEXT,
                    output_summary_json TEXT NOT NULL DEFAULT '{}',
                    input_summary_json TEXT NOT NULL DEFAULT '{}',
                    created_at TEXT NOT NULL
                );",
            )
            .unwrap();
            let insert = |aid: &str, body: &str, secs_ago: i64| {
                let summary = json!({
                    "ok": false,
                    "bytes": body.len(),
                    "error_code": "tool_error",
                    "excerpt": body,
                })
                .to_string();
                let ts = (now - chrono::Duration::seconds(secs_ago))
                    .format("%Y-%m-%dT%H:%M:%SZ")
                    .to_string();
                conn.execute(
                    "INSERT INTO trace_spans (agent_id, session_id, kind, name, status, error_code, output_summary_json, created_at)
                     VALUES (?1, 'brain-ops', 'tool_exec', 'app_call', 'error', 'tool_error', ?2, ?3)",
                    params![aid, summary, ts],
                )
                .unwrap();
            };
            // Group A: same upstream MySQL error class, different column names + timestamps.
            insert(
                "proj-a",
                "app_call 失败: Unknown column 'deleted_at' in 'where clause' (HTTP 400)",
                40,
            );
            insert(
                "proj-a",
                "app_call 失败: Unknown column 'board_sort_9' in 'where clause' (HTTP 400)",
                30,
            );
            insert(
                "proj-b",
                "app_call 失败: Unknown column 'created_by_user' in 'where clause' (HTTP 400)",
                20,
            );
            // Group B: same (tool, error_code) but a different upstream failure class.
            for secs in [50, 45, 25] {
                insert(
                    if secs == 25 { "proj-b" } else { "proj-a" },
                    "app_call 失败: Duplicate entry 'board-42' for key 'PRIMARY' (HTTP 409)",
                    secs,
                );
            }
            // Group C: local RPC contract error (missing required argument).
            for secs in [60, 55, 35] {
                insert(
                    if secs == 35 { "proj-b" } else { "proj-a" },
                    "app_call 失败: app_call(action='call') 缺少必填参数 `app_id`",
                    secs,
                );
            }
        }

        let candidates = detect_systemic_feedback_candidates(&db);
        let app_call: Vec<_> = candidates
            .iter()
            .filter(|c| c.fingerprint.as_deref().is_some_and(|f| f.starts_with("systemic:tool:app_call:tool_error:")))
            .collect();
        assert_eq!(
            app_call.len(),
            3,
            "expected exactly 3 distinct body-digest groups, got {:?}",
            candidates.iter().map(|c| c.fingerprint.clone()).collect::<Vec<_>>()
        );
        let digests: std::collections::BTreeSet<String> = app_call
            .iter()
            .map(|c| {
                c.evidence.as_ref().unwrap()["body_digest"]
                    .as_str()
                    .unwrap()
                    .to_owned()
            })
            .collect();
        assert_eq!(digests.len(), 3, "digests must be distinct: {digests:?}");
        // Each group must carry its own digest + readable sample body in the evidence.
        for c in &app_call {
            let ev = c.evidence.as_ref().unwrap();
            let digest = ev["body_digest"].as_str().unwrap();
            assert!((8..=16).contains(&digest.len()), "digest len: {digest}");
            assert!(c.fingerprint.as_deref().unwrap().ends_with(digest));
            let sample = ev["sample_body"].as_str().unwrap();
            assert!(!sample.is_empty() && sample.chars().count() <= 200);
        }
        // Group A: the 3 MySQL `Unknown column` rows must collapse into ONE group of count 3
        // (not merged with group B/C, not split 3 ways).
        let mysql = app_call
            .iter()
            .find(|c| {
                c.evidence.as_ref().unwrap()["sample_body"]
                    .as_str()
                    .unwrap()
                    .contains("Unknown column")
            })
            .expect("MySQL group missing");
        assert_eq!(mysql.evidence.as_ref().unwrap()["total_errors_6h"], 3);
        let sample = mysql.evidence.as_ref().unwrap()["sample_body"].as_str().unwrap();
        assert!(sample.contains("Unknown column"));
        // Different column names must normalize to the same digest.
        let (d1, _) = upstream_body_digest(&json!({"excerpt": "Unknown column 'a' in 'where clause' (HTTP 400)"}).to_string());
        let (d2, _) = upstream_body_digest(&json!({"excerpt": "Unknown column 'zzz_9' in 'where clause' (HTTP 400)"}).to_string());
        let (d3, _) = upstream_body_digest(&json!({"excerpt": "Duplicate entry 'board-42' for key 'PRIMARY' (HTTP 409)"}).to_string());
        assert_eq!(d1, d2, "same upstream error class must share digest");
        assert_ne!(d1, d3, "different upstream error classes must differ");
    }

    /// T-54 / fb_2f3f7fe33b3e: benign `grep`/`pgrep` exit-1 no-match probes must never be
    /// aggregated into a cross-agent systemic tool defect ticket, while genuine `grep` exit-2
    /// failures on the very same `(bash, exec_nonzero)` pair must still be detected.
    #[test]
    fn benign_grep_pgrep_exit_one_excluded_from_systemic_tool_errors_but_exit_two_still_counted() {
        let db = open_shared_in_memory().unwrap();
        {
            let conn = db.lock().unwrap();
            conn.execute_batch(
                "CREATE TABLE trace_spans (
                    id INTEGER PRIMARY KEY AUTOINCREMENT,
                    agent_id TEXT NOT NULL,
                    session_id TEXT NOT NULL,
                    kind TEXT NOT NULL,
                    name TEXT NOT NULL,
                    status TEXT NOT NULL,
                    error_code TEXT,
                    input_summary_json TEXT NOT NULL DEFAULT '{}',
                    output_summary_json TEXT NOT NULL DEFAULT '{}',
                    created_at TEXT NOT NULL
                );
                CREATE TABLE session_friction_events (
                    id INTEGER PRIMARY KEY AUTOINCREMENT,
                    agent_id TEXT NOT NULL,
                    session_id TEXT NOT NULL,
                    kind TEXT NOT NULL,
                    count INTEGER NOT NULL DEFAULT 1,
                    detail_json TEXT NOT NULL DEFAULT '{}',
                    created_at TEXT NOT NULL
                );",
            )
            .unwrap();
            let insert = |aid: &str, input: &str, output: &str| {
                conn.execute(
                    "INSERT INTO trace_spans (agent_id, session_id, kind, name, status, error_code, input_summary_json, output_summary_json, created_at)
                     VALUES (?1, 'brain-ops', 'tool_exec', 'bash', 'error', 'exec_nonzero', ?2, ?3, strftime('%Y-%m-%dT%H:%M:%SZ', 'now'))",
                    params![aid, input, output],
                )
                .unwrap();
            };
            // Benign batch 1: `pgrep` exit 1 with empty stderr (no "exit 1 = no match" marker in the
            // stored output yet — only the input command + exit_code identify it as a benign probe).
            for aid in ["proj-a", "proj-a", "proj-b"] {
                insert(
                    aid,
                    r#"{"command":"pgrep -f astmora"}"#,
                    r#"{"ok":false,"exit_code":1,"stderr":""}"#,
                );
            }
            // Benign batch 2: probe already labeled with the "exit 1 = no match" marker.
            for aid in ["proj-a", "proj-b", "proj-b"] {
                insert(
                    aid,
                    r#"{"command":"grep -rn foo src"}"#,
                    r#"{"ok":false,"excerpt":"Benign probe (grep -rn foo src; exit_code=1): exit 1 = no match (not a fault; do not retry blindly)."}"#,
                );
            }
        }

        let benign_only = detect_systemic_feedback_candidates(&db);
        assert!(
            !benign_only.iter().any(|c| c
                .fingerprint
                .as_deref()
                .is_some_and(|f| f.starts_with("systemic:tool:bash:exec_nonzero:"))),
            "benign grep/pgrep exit-1 probes must not raise a systemic tool defect: {:?}",
            benign_only.iter().map(|c| c.fingerprint.clone()).collect::<Vec<_>>()
        );

        {
            let conn = db.lock().unwrap();
            // Genuine failure: `grep` exit 2 (bad regex / missing file) across 2 agents.
            for aid in ["proj-a", "proj-a", "proj-b"] {
                conn.execute(
                    "INSERT INTO trace_spans (agent_id, session_id, kind, name, status, error_code, input_summary_json, output_summary_json, created_at)
                     VALUES (?1, 'brain-ops', 'tool_exec', 'bash', 'error', 'exec_nonzero', ?2, ?3, strftime('%Y-%m-%dT%H:%M:%SZ', 'now'))",
                    params![
                        aid,
                        r#"{"command":"grep -E 'x' file"}"#,
                        r#"{"ok":false,"exit_code":2,"stderr":"grep: bad regex"}"#
                    ],
                )
                .unwrap();
            }
        }

        let after_real_error = detect_systemic_feedback_candidates(&db);
        assert!(
            after_real_error.iter().any(|c| c
                .fingerprint
                .as_deref()
                .is_some_and(|f| f.starts_with("systemic:tool:bash:exec_nonzero:"))),
            "grep exit-2 failures must still raise a systemic tool defect: {:?}",
            after_real_error.iter().map(|c| c.fingerprint.clone()).collect::<Vec<_>>()
        );
    }
}
