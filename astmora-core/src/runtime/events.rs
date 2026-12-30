use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::llm::TokenUsage;

use super::security::{ApprovalDecision, RiskLevel};

/// Envelope published onto the runtime-wide broadcast bus (`GET /api/events`).
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct BroadcastEvent {
    pub agent_id: String,
    pub event: RuntimeEvent,
}

/// Real-time execution events streamed over SSE (`POST /api/agent/{id}/chat`) and the
/// runtime-wide event bus (`GET /api/events`).
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum RuntimeEvent {
    TurnStart {
        agent_id: String,
        session_id: String,
        user_seq: i64,
    },
    ThinkingDelta {
        session_id: String,
        delta: String,
    },
    ContentDelta {
        session_id: String,
        delta: String,
    },
    ToolStart {
        session_id: String,
        call_id: String,
        name: String,
        arguments: Value,
    },
    ToolOutputDelta {
        session_id: String,
        call_id: String,
        name: String,
        stream: String,
        delta: String,
    },
    ToolResult {
        session_id: String,
        call_id: String,
        name: String,
        ok: bool,
        output: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        tool_path: Option<String>,
    },
    SteerQueued {
        session_id: String,
        message: String,
        pending_count: usize,
    },
    SteerApplied {
        session_id: String,
        user_seq: i64,
        message: String,
    },
    LoopWarning {
        session_id: String,
        reason: String,
        repeat_count: usize,
        circuit_broken: bool,
    },
    SessionForked {
        parent_session_id: String,
        session_id: String,
        engine: String,
        goal: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        capability: Option<String>,
        #[serde(default)]
        background: bool,
    },
    SessionFinished {
        parent_session_id: String,
        session_id: String,
        ok: bool,
        summary: String,
        #[serde(default)]
        background: bool,
    },
    ForkCallbackDelivered {
        parent_session_id: String,
        fork_session_ids: Vec<String>,
        triggered_turn: bool,
    },
    BranchMerged {
        parent_session_id: String,
        branch_session_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        role: Option<String>,
        status: String,
        merge_mode: String,
        summary: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        artifacts: Vec<String>,
        #[serde(default)]
        consolidation_triggered: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        consolidation_reason: Option<String>,
    },
    CompactScheduled {
        task_id: String,
        created_by: String,
        target_agent_id: String,
        target_session_id: String,
        watermark_seq: i64,
    },
    CompactCompleted {
        task_id: String,
        target_agent_id: String,
        target_session_id: String,
        worker_session_id: String,
        ok: bool,
    },
    /// Consecutive compaction failures tripped the circuit breaker for a target session:
    /// automatic re-scheduling is now in cooldown; human attention (switch session) is needed.
    CompactCooldown {
        target_agent_id: String,
        target_session_id: String,
        consecutive_failures: i64,
        cooldown_until: String,
        last_error: String,
    },
    ScheduleCreated {
        schedule_id: String,
        target: String,
        kind: String,
        next_fire_at: String,
        content: String,
    },
    ScheduleFired {
        schedule_id: String,
        session_id: String,
        target: String,
        kind: String,
        content: String,
        triggered_turn: bool,
    },
    ScheduleCancelled {
        schedule_id: String,
    },
    TriggerFired {
        trigger: String,
        session_id: String,
        reason: String,
    },
    CapabilityMutated {
        action: String,
        capability_id: String,
    },
    AgentMutated {
        action: String,
        target_agent_id: String,
    },
    HubDelegated {
        task_id: String,
        target_agent_id: String,
        session_mode: String,
        background: bool,
        task: String,
    },
    HubDelegationFinished {
        task_id: String,
        target_agent_id: String,
        session_id: String,
        ok: bool,
        deliverable: String,
    },
    DirectLinkChanged {
        action: String,
        link_id: String,
        task_id: String,
        agent_a: String,
        agent_b: String,
    },
    CollabMessage {
        from_agent_id: String,
        to_agent_id: String,
        route: String,
        task_id: String,
        session_mode: String,
        background: bool,
        message: String,
    },
    CollabReply {
        from_agent_id: String,
        to_agent_id: String,
        task_id: String,
        session_id: String,
        ok: bool,
        reply: String,
    },
    SoulTakeoverRecovered {
        snapshot_id: String,
        slot: String,
        rolled_back: bool,
        intent: String,
    },
    ApprovalRequired {
        session_id: String,
        approval_id: String,
        tool_name: String,
        risk: RiskLevel,
        reason: String,
        summary: String,
        approval_key: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        source: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        category: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        title: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        flow: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        stage_index: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        stage_total: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        stage_label: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        details: Option<Value>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        allowed_decisions: Vec<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        downgrade_label: Option<String>,
    },
    ApprovalResolved {
        session_id: String,
        approval_id: String,
        tool_name: String,
        decision: ApprovalDecision,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
    },
    CredentialRequired {
        session_id: String,
        request_id: String,
        credential_id: String,
        name: String,
        kind: String,
        system: String,
        reason: String,
    },
    CredentialResolved {
        session_id: String,
        request_id: String,
        credential_id: String,
        submitted: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
    },
    SecurityBlocked {
        session_id: String,
        tool_name: String,
        risk: RiskLevel,
        reason: String,
        summary: String,
    },
    BoardUpdated {
        action: String,
        dag_id: String,
        owner_agent_id: String,
        status: String,
    },
    AttentionUpdated {
        session_id: String,
        action: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        current_focus: Option<String>,
        deferred_count: usize,
    },
    BrowserOpen {
        session_id: String,
        url: String,
        display_url: String,
        title: String,
    },
    Usage {
        session_id: String,
        usage: TokenUsage,
    },
    TraceSpan {
        session_id: String,
        trace_id: String,
        span_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        parent_span_id: Option<String>,
        round: usize,
        kind: String,
        name: String,
        status: String,
        duration_ms: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error_code: Option<String>,
        metrics: Value,
    },
    Done {
        agent_id: String,
        session_id: String,
        assistant_seq: Option<i64>,
        content: String,
    },
    Error {
        session_id: String,
        message: String,
    },
}

impl RuntimeEvent {
    /// Return the primary session ID associated with this event (used for SSE filtering).
    pub fn session_id(&self) -> Option<&str> {
        match self {
            Self::TurnStart { session_id, .. }
            | Self::ThinkingDelta { session_id, .. }
            | Self::ContentDelta { session_id, .. }
            | Self::ToolStart { session_id, .. }
            | Self::ToolOutputDelta { session_id, .. }
            | Self::ToolResult { session_id, .. }
            | Self::SteerQueued { session_id, .. }
            | Self::SteerApplied { session_id, .. }
            | Self::LoopWarning { session_id, .. }
            | Self::SessionForked { session_id, .. }
            | Self::SessionFinished { session_id, .. }
            | Self::ApprovalRequired { session_id, .. }
            | Self::ApprovalResolved { session_id, .. }
            | Self::CredentialRequired { session_id, .. }
            | Self::CredentialResolved { session_id, .. }
            | Self::SecurityBlocked { session_id, .. }
            | Self::AttentionUpdated { session_id, .. }
            | Self::BrowserOpen { session_id, .. }
            | Self::Usage { session_id, .. }
            | Self::TraceSpan { session_id, .. }
            | Self::Done { session_id, .. }
            | Self::Error { session_id, .. }
            | Self::BranchMerged {
                branch_session_id: session_id,
                ..
            } => Some(session_id.as_str()),
            Self::ForkCallbackDelivered {
                parent_session_id, ..
            } => Some(parent_session_id.as_str()),
            Self::CompactScheduled {
                target_session_id, ..
            }
            | Self::CompactCompleted {
                target_session_id, ..
            }
            | Self::CompactCooldown {
                target_session_id, ..
            } => Some(target_session_id.as_str()),
            Self::ScheduleFired { session_id, .. } | Self::TriggerFired { session_id, .. } => {
                Some(session_id.as_str())
            }
            Self::HubDelegationFinished { session_id, .. }
            | Self::CollabReply { session_id, .. } => Some(session_id.as_str()),
            Self::ScheduleCreated { .. }
            | Self::ScheduleCancelled { .. }
            | Self::CapabilityMutated { .. }
            | Self::AgentMutated { .. }
            | Self::HubDelegated { .. }
            | Self::DirectLinkChanged { .. }
            | Self::CollabMessage { .. }
            | Self::SoulTakeoverRecovered { .. }
            | Self::BoardUpdated { .. } => None,
        }
    }

    /// Return the parent session ID when this event originates from a child fork or callback.
    pub fn parent_session_id(&self) -> Option<&str> {
        match self {
            Self::SessionForked {
                parent_session_id, ..
            }
            | Self::SessionFinished {
                parent_session_id, ..
            }
            | Self::BranchMerged {
                parent_session_id, ..
            }
            | Self::ForkCallbackDelivered {
                parent_session_id, ..
            } => Some(parent_session_id.as_str()),
            _ => None,
        }
    }

    /// Rewrite `session_id` (and child-fork `parent_session_id`) when bridging a P0 OwnerLive
    /// turn executed on `intelligence-hub:brain-ops` directly into an active Front Desk tab SSE
    /// stream (`main` / `chat-*`) so existing UI tabs render every delta/tool card transparently.
    pub fn with_rewritten_session_id(mut self, from_sid: &str, to_sid: &str) -> Self {
        if from_sid == to_sid {
            return self;
        }
        let swap = |sid: &mut String| {
            if sid == from_sid {
                *sid = to_sid.to_owned();
            }
        };
        match &mut self {
            Self::TurnStart { session_id, .. }
            | Self::ThinkingDelta { session_id, .. }
            | Self::ContentDelta { session_id, .. }
            | Self::ToolStart { session_id, .. }
            | Self::ToolOutputDelta { session_id, .. }
            | Self::ToolResult { session_id, .. }
            | Self::SteerQueued { session_id, .. }
            | Self::SteerApplied { session_id, .. }
            | Self::LoopWarning { session_id, .. }
            | Self::ApprovalRequired { session_id, .. }
            | Self::ApprovalResolved { session_id, .. }
            | Self::CredentialRequired { session_id, .. }
            | Self::CredentialResolved { session_id, .. }
            | Self::SecurityBlocked { session_id, .. }
            | Self::AttentionUpdated { session_id, .. }
            | Self::BrowserOpen { session_id, .. }
            | Self::Usage { session_id, .. }
            | Self::TraceSpan { session_id, .. }
            | Self::Done { session_id, .. }
            | Self::Error { session_id, .. }
            | Self::ScheduleFired { session_id, .. }
            | Self::TriggerFired { session_id, .. }
            | Self::HubDelegationFinished { session_id, .. }
            | Self::CollabReply { session_id, .. } => swap(session_id),
            Self::SessionForked {
                parent_session_id,
                session_id,
                ..
            }
            | Self::SessionFinished {
                parent_session_id,
                session_id,
                ..
            } => {
                swap(parent_session_id);
                swap(session_id);
            }
            Self::BranchMerged {
                parent_session_id,
                branch_session_id,
                ..
            } => {
                swap(parent_session_id);
                swap(branch_session_id);
            }
            Self::ForkCallbackDelivered {
                parent_session_id, ..
            } => swap(parent_session_id),
            Self::CompactScheduled {
                target_session_id, ..
            }
            | Self::CompactCompleted {
                target_session_id, ..
            }
            | Self::CompactCooldown {
                target_session_id, ..
            } => swap(target_session_id),
            Self::ScheduleCreated { .. }
            | Self::ScheduleCancelled { .. }
            | Self::CapabilityMutated { .. }
            | Self::AgentMutated { .. }
            | Self::HubDelegated { .. }
            | Self::DirectLinkChanged { .. }
            | Self::CollabMessage { .. }
            | Self::SoulTakeoverRecovered { .. }
            | Self::BoardUpdated { .. } => {}
        }
        self
    }
}
