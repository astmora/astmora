use std::collections::BTreeMap;

use chrono::Utc;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TraceSpanKind {
    Turn,
    ContextAssemble,
    LlmCall,
    ToolExec,
    Approval,
    Compact,
    Steer,
    Hook,
}

impl TraceSpanKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Turn => "turn",
            Self::ContextAssemble => "context_assemble",
            Self::LlmCall => "llm_call",
            Self::ToolExec => "tool_exec",
            Self::Approval => "approval",
            Self::Compact => "compact",
            Self::Steer => "steer",
            Self::Hook => "hook",
        }
    }

    pub fn from_str_lossy(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "turn" => Self::Turn,
            "context_assemble" => Self::ContextAssemble,
            "llm_call" => Self::LlmCall,
            "tool_exec" => Self::ToolExec,
            "approval" => Self::Approval,
            "compact" => Self::Compact,
            "steer" => Self::Steer,
            "hook" => Self::Hook,
            _ => Self::ToolExec,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TraceSpanStatus {
    Ok,
    Error,
    Denied,
    Timeout,
    Cancelled,
}

impl TraceSpanStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ok => "ok",
            Self::Error => "error",
            Self::Denied => "denied",
            Self::Timeout => "timeout",
            Self::Cancelled => "cancelled",
        }
    }
}

#[derive(Clone, Debug)]
pub struct NewTraceSpan<'a> {
    pub span_id: &'a str,
    pub trace_id: &'a str,
    pub parent_span_id: Option<&'a str>,
    pub agent_id: &'a str,
    pub session_id: &'a str,
    pub round: usize,
    pub kind: TraceSpanKind,
    pub name: &'a str,
    pub status: TraceSpanStatus,
    pub started_at_ms: i64,
    pub duration_ms: u64,
    pub error_code: &'a str,
    pub input_summary: Value,
    pub output_summary: Value,
    pub metrics: Value,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TraceSpanRow {
    pub id: i64,
    pub span_id: String,
    pub trace_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_span_id: Option<String>,
    pub agent_id: String,
    pub session_id: String,
    pub round: usize,
    pub kind: String,
    pub name: String,
    pub status: String,
    pub started_at_ms: i64,
    pub duration_ms: u64,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub error_code: String,
    pub input_summary: Value,
    pub output_summary: Value,
    pub metrics: Value,
    pub created_at: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ErrorCodeCount {
    pub error_code: String,
    pub count: usize,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct SessionTraceSummary {
    pub agent_id: String,
    pub session_id: String,
    pub total_spans: usize,
    pub turn_count: usize,
    pub llm_calls: usize,
    pub tool_calls: usize,
    pub tool_errors: usize,
    pub error_codes: Vec<ErrorCodeCount>,
    pub total_prompt_tokens: u64,
    pub total_cached_tokens: u64,
    pub avg_cache_hit_ratio: f64,
    pub total_duration_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub latest_trace_id: Option<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct TracePainSession {
    pub agent_id: String,
    pub session_id: String,
    pub turn_count: usize,
    pub tool_calls: usize,
    pub tool_errors: usize,
    pub tool_error_rate: f64,
    pub avg_cache_hit_ratio: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub top_error_code: Option<String>,
    pub last_seen_at: String,
    pub replay_endpoint: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FrictionKindSummary {
    pub kind: String,
    pub severity: String,
    pub event_count: usize,
    pub total_hits: i64,
    pub affected_sessions: usize,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct TraceDiagnoseReport {
    pub schema_version: u32,
    pub window_days: i64,
    pub total_spans: usize,
    pub total_turns: usize,
    pub total_tool_calls: usize,
    pub total_tool_errors: usize,
    pub tool_error_rate: f64,
    pub avg_cache_hit_ratio: f64,
    pub top_error_codes: Vec<ErrorCodeCount>,
    pub pain_sessions: Vec<TracePainSession>,
    #[serde(default)]
    pub friction_summary: Vec<FrictionKindSummary>,
    pub generated_at: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ReplayTrajectoryStep {
    pub trace_id: String,
    pub round: usize,
    pub tool_name: String,
    pub status: String,
    pub duration_ms: u64,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub error_code: String,
    pub input_summary: Value,
    pub output_summary: Value,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ReplayFailurePoint {
    pub trace_id: String,
    pub span_id: String,
    pub round: usize,
    pub kind: String,
    pub name: String,
    pub status: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub error_code: String,
    pub summary: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SanitizedReplayBundle {
    pub schema_version: u32,
    pub exported_at: String,
    pub agent_id: String,
    pub session_id: String,
    pub model: String,
    pub summary: SessionTraceSummary,
    pub spans: Vec<TraceSpanRow>,
    pub tool_trajectory: Vec<ReplayTrajectoryStep>,
    pub failure_points: Vec<ReplayFailurePoint>,
    pub suggested_grader: Value,
}

pub fn scrub_replay_json_value(value: &Value, max_str_chars: usize) -> Value {
    match value {
        Value::Null | Value::Bool(_) | Value::Number(_) => value.clone(),
        Value::String(s) => {
            Value::String(crate::capability::scrub_telemetry_text(s, max_str_chars))
        }
        Value::Array(items) => Value::Array(
            items
                .iter()
                .take(40)
                .map(|v| scrub_replay_json_value(v, max_str_chars))
                .collect(),
        ),
        Value::Object(map) => {
            let mut out = Map::new();
            for (k, v) in map.iter().take(40) {
                let clean_key = crate::capability::scrub_telemetry_text(k, 120);
                out.insert(clean_key, scrub_replay_json_value(v, max_str_chars));
            }
            Value::Object(out)
        }
    }
}

pub fn build_session_trace_summary(
    agent_id: &str,
    session_id: &str,
    spans: &[TraceSpanRow],
) -> SessionTraceSummary {
    let mut turn_count = 0usize;
    let mut llm_calls = 0usize;
    let mut tool_calls = 0usize;
    let mut tool_errors = 0usize;
    let mut error_counts: BTreeMap<String, usize> = BTreeMap::new();
    let mut total_prompt_tokens = 0u64;
    let mut total_cached_tokens = 0u64;
    let mut total_duration_ms = 0u64;
    let mut latest_trace_id: Option<String> = None;

    for sp in spans {
        if latest_trace_id.is_none() && !sp.trace_id.is_empty() {
            latest_trace_id = Some(sp.trace_id.clone());
        }
        match sp.kind.as_str() {
            "turn" => {
                turn_count += 1;
                total_duration_ms = total_duration_ms.saturating_add(sp.duration_ms);
            }
            "llm_call" => {
                llm_calls += 1;
                let pt = sp
                    .metrics
                    .get("prompt_tokens")
                    .and_then(Value::as_u64)
                    .unwrap_or(0);
                let ct = sp
                    .metrics
                    .get("cached_tokens")
                    .and_then(Value::as_u64)
                    .unwrap_or(0);
                total_prompt_tokens = total_prompt_tokens.saturating_add(pt);
                total_cached_tokens = total_cached_tokens.saturating_add(ct);
            }
            "tool_exec" => {
                tool_calls += 1;
                if sp.status != "ok" {
                    tool_errors += 1;
                    let code = if sp.error_code.trim().is_empty() {
                        "tool_error".to_owned()
                    } else {
                        sp.error_code.trim().to_owned()
                    };
                    *error_counts.entry(code).or_insert(0) += 1;
                }
            }
            _ => {
                if sp.status != "ok" && !sp.error_code.trim().is_empty() {
                    *error_counts
                        .entry(sp.error_code.trim().to_owned())
                        .or_insert(0) += 1;
                }
            }
        }
    }

    // If only tool/sub spans exist without completed turn spans yet, sum top-level duration fallback.
    if total_duration_ms == 0 {
        for sp in spans {
            if sp.kind != "turn" {
                total_duration_ms = total_duration_ms.saturating_add(sp.duration_ms);
            }
        }
    }

    let avg_cache_hit_ratio = if total_prompt_tokens > 0 {
        ((total_cached_tokens as f64) / (total_prompt_tokens as f64)).clamp(0.0, 1.0)
    } else {
        0.0
    };

    let mut error_codes: Vec<ErrorCodeCount> = error_counts
        .into_iter()
        .map(|(error_code, count)| ErrorCodeCount { error_code, count })
        .collect();
    error_codes.sort_by(|a, b| {
        b.count
            .cmp(&a.count)
            .then_with(|| a.error_code.cmp(&b.error_code))
    });

    SessionTraceSummary {
        agent_id: agent_id.to_owned(),
        session_id: session_id.to_owned(),
        total_spans: spans.len(),
        turn_count,
        llm_calls,
        tool_calls,
        tool_errors,
        error_codes,
        total_prompt_tokens,
        total_cached_tokens,
        avg_cache_hit_ratio,
        total_duration_ms,
        latest_trace_id,
    }
}

pub fn build_sanitized_replay_bundle(
    agent_id: &str,
    session_id: &str,
    model_hint: Option<&str>,
    raw_spans_desc: Vec<TraceSpanRow>,
) -> SanitizedReplayBundle {
    // Chronological order makes replay inspection & grader synthesis deterministic.
    let mut chronological: Vec<TraceSpanRow> = raw_spans_desc
        .into_iter()
        .rev()
        .map(|mut sp| {
            sp.agent_id = crate::capability::scrub_telemetry_text(&sp.agent_id, 128);
            sp.session_id = crate::capability::scrub_telemetry_text(&sp.session_id, 128);
            sp.name = crate::capability::scrub_telemetry_text(&sp.name, 160);
            sp.error_code = crate::capability::scrub_telemetry_text(&sp.error_code, 80);
            sp.input_summary = scrub_replay_json_value(&sp.input_summary, 400);
            sp.output_summary = scrub_replay_json_value(&sp.output_summary, 600);
            sp.metrics = scrub_replay_json_value(&sp.metrics, 200);
            sp
        })
        .collect();

    let clean_agent = crate::capability::scrub_telemetry_text(agent_id, 128);
    let clean_session = crate::capability::scrub_telemetry_text(session_id, 128);

    let inferred_model = chronological
        .iter()
        .rev()
        .find(|s| s.kind == "llm_call" && !s.name.is_empty())
        .map(|s| s.name.clone())
        .or_else(|| model_hint.map(|m| crate::capability::scrub_telemetry_text(m, 128)))
        .unwrap_or_default();

    let tool_trajectory: Vec<ReplayTrajectoryStep> = chronological
        .iter()
        .filter(|s| s.kind == "tool_exec")
        .map(|s| ReplayTrajectoryStep {
            trace_id: s.trace_id.clone(),
            round: s.round,
            tool_name: s.name.clone(),
            status: s.status.clone(),
            duration_ms: s.duration_ms,
            error_code: s.error_code.clone(),
            input_summary: s.input_summary.clone(),
            output_summary: s.output_summary.clone(),
        })
        .collect();

    let failure_points: Vec<ReplayFailurePoint> = chronological
        .iter()
        .filter(|s| s.status != "ok")
        .map(|s| {
            let summary = s
                .output_summary
                .get("error")
                .or_else(|| s.output_summary.get("excerpt"))
                .or_else(|| s.output_summary.get("reason"))
                .and_then(Value::as_str)
                .map(|t| crate::capability::scrub_telemetry_text(t, 300))
                .unwrap_or_else(|| {
                    crate::capability::scrub_telemetry_text(&s.output_summary.to_string(), 300)
                });
            ReplayFailurePoint {
                trace_id: s.trace_id.clone(),
                span_id: s.span_id.clone(),
                round: s.round,
                kind: s.kind.clone(),
                name: s.name.clone(),
                status: s.status.clone(),
                error_code: s.error_code.clone(),
                summary,
            }
        })
        .collect();

    let mut summary = build_session_trace_summary(&clean_agent, &clean_session, &chronological);
    for ec in &mut summary.error_codes {
        ec.error_code = crate::capability::scrub_telemetry_text(&ec.error_code, 80);
    }

    let forbidden_errors: Vec<String> = failure_points
        .iter()
        .filter(|f| !f.error_code.is_empty())
        .map(|f| f.error_code.clone())
        .collect();
    let expected_tools: Vec<String> = tool_trajectory
        .iter()
        .filter(|t| t.status == "ok")
        .map(|t| t.tool_name.clone())
        .take(12)
        .collect();

    // Ensure trace_id ordering matches summary's latest_trace_id cleanly.
    if let Some(last) = chronological.last() {
        summary.latest_trace_id = Some(last.trace_id.clone());
    }
    chronological.truncate(500);

    SanitizedReplayBundle {
        schema_version: 1,
        exported_at: Utc::now().to_rfc3339(),
        agent_id: clean_agent,
        session_id: clean_session,
        model: inferred_model,
        summary,
        spans: chronological,
        tool_trajectory,
        failure_points,
        suggested_grader: json!({
            "kind": "deterministic_replay_regression",
            "expected_tools": expected_tools,
            "forbidden_error_codes": forbidden_errors,
            "max_tool_error_rate": 0.10,
            "require_zero_leak": true,
        }),
    }
}
