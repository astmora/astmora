use std::time::Instant;

use chrono::Utc;
use serde_json::{json, Value};
use tokio::sync::{broadcast, mpsc};
use uuid::Uuid;

use crate::domain::{ArchiveStore, NewTraceSpan, TraceSpanKind, TraceSpanStatus};

use super::events::{BroadcastEvent, RuntimeEvent};

pub type EventSink = mpsc::UnboundedSender<RuntimeEvent>;

/// Lightweight runtime span emitter persisting to SQLite `trace_spans` and streaming `RuntimeEvent::TraceSpan`.
#[derive(Clone)]
pub struct TraceCollector {
    archive: ArchiveStore,
    events_tx: broadcast::Sender<BroadcastEvent>,
    agent_id: String,
    session_id: String,
    trace_id: String,
}

impl TraceCollector {
    pub fn new(
        archive: ArchiveStore,
        events_tx: broadcast::Sender<BroadcastEvent>,
        agent_id: impl Into<String>,
        session_id: impl Into<String>,
        trace_id: impl Into<String>,
    ) -> Self {
        Self {
            archive,
            events_tx,
            agent_id: agent_id.into(),
            session_id: session_id.into(),
            trace_id: trace_id.into(),
        }
    }

    pub fn trace_id(&self) -> &str {
        &self.trace_id
    }

    pub fn new_span_id() -> String {
        format!("sp_{}", &Uuid::new_v4().simple().to_string()[..12])
    }

    #[allow(clippy::too_many_arguments)]
    pub fn record_span(
        &self,
        events: Option<&EventSink>,
        span_id: Option<&str>,
        parent_span_id: Option<&str>,
        round: usize,
        kind: TraceSpanKind,
        name: &str,
        status: TraceSpanStatus,
        started_at_ms: i64,
        duration_ms: u64,
        error_code: &str,
        input_summary: Value,
        output_summary: Value,
        metrics: Value,
    ) -> String {
        let sid = span_id
            .filter(|s| !s.trim().is_empty())
            .map(ToOwned::to_owned)
            .unwrap_or_else(Self::new_span_id);
        let _ = self.archive.record_trace_span(&NewTraceSpan {
            span_id: &sid,
            trace_id: &self.trace_id,
            parent_span_id,
            agent_id: &self.agent_id,
            session_id: &self.session_id,
            round,
            kind,
            name,
            status,
            started_at_ms,
            duration_ms,
            error_code,
            input_summary,
            output_summary,
            metrics: metrics.clone(),
        });
        let ev = RuntimeEvent::TraceSpan {
            session_id: self.session_id.clone(),
            trace_id: self.trace_id.clone(),
            span_id: sid.clone(),
            parent_span_id: parent_span_id.map(ToOwned::to_owned),
            round,
            kind: kind.as_str().to_owned(),
            name: name.to_owned(),
            status: status.as_str().to_owned(),
            duration_ms,
            error_code: (!error_code.trim().is_empty()).then(|| error_code.to_owned()),
            metrics,
        };
        if let Some(tx) = events {
            let _ = tx.send(ev.clone());
        }
        let _ = self.events_tx.send(BroadcastEvent {
            agent_id: self.agent_id.clone(),
            event: ev,
        });
        sid
    }

    pub fn elapsed_ms(started: Instant) -> u64 {
        started.elapsed().as_millis() as u64
    }

    pub fn now_ms() -> i64 {
        Utc::now().timestamp_millis()
    }
}

pub fn summarize_tool_args_json(arguments: &Value) -> Value {
    let mut out = serde_json::Map::new();
    for key in [
        "path",
        "file_path",
        "command",
        "action",
        "pattern",
        "query",
        "goal",
        "url",
    ] {
        if let Some(val) = arguments.get(key) {
            let trimmed = match val {
                Value::String(s) => Value::String(s.chars().take(180).collect()),
                other => other.clone(),
            };
            out.insert(key.to_owned(), trimmed);
        }
    }
    if out.is_empty() {
        let s: String = arguments.to_string().chars().take(180).collect();
        out.insert("raw".to_owned(), Value::String(s));
    }
    Value::Object(out)
}

pub fn summarize_tool_output_json(
    ok: bool,
    content: &str,
    tool_path: Option<&str>,
    error_code: &str,
) -> Value {
    let excerpt: String = content.chars().take(240).collect();
    let mut obj = serde_json::Map::new();
    obj.insert("ok".to_owned(), json!(ok));
    obj.insert("bytes".to_owned(), json!(content.len()));
    if let Some(p) = tool_path.filter(|p| !p.trim().is_empty()) {
        obj.insert("path".to_owned(), json!(p));
    }
    if !error_code.is_empty() {
        obj.insert("error_code".to_owned(), json!(error_code));
    }
    obj.insert("excerpt".to_owned(), json!(excerpt));
    Value::Object(obj)
}

/// Deterministic classifier mapping failed tool outputs to canonical harness error codes.
pub fn classify_raw_tool_error_code(tool_name: &str, ok: bool, content: &str) -> &'static str {
    super::tool_pipeline::classify_tool_error_code(tool_name, ok, content)
        .map(|c| c.as_str())
        .unwrap_or("")
}
