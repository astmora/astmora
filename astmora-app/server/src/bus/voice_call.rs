use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::Duration,
};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

pub const DEFAULT_CALL_TIMEOUT_SECS: u64 = 60;
pub const MIN_CALL_TIMEOUT_SECS: u64 = 15;
pub const MAX_CALL_TIMEOUT_SECS: u64 = 180;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VoiceCallStatus {
    Ringing,
    Answered,
    Declined,
    Missed,
    Cancelled,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VoiceCallUrgency {
    Normal,
    Urgent,
}

impl VoiceCallUrgency {
    pub fn parse(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "urgent" | "high" | "critical" | "emergency" => Self::Urgent,
            _ => Self::Normal,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VoiceCallKind {
    #[default]
    Hub,
    Group,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VoiceCallInvite {
    pub call_id: String,
    #[serde(default)]
    pub kind: VoiceCallKind,
    pub agent_id: String,
    pub agent_name: String,
    pub session_id: String,
    pub reason: String,
    pub opening_line: String,
    pub urgency: VoiceCallUrgency,
    pub status: VoiceCallStatus,
    pub created_at: DateTime<Utc>,
    pub expires_at: DateTime<Utc>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resolved_at: Option<DateTime<Utc>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resolved_by: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub room_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub participant_count: Option<u32>,
}

#[derive(Debug, Clone)]
pub struct NewVoiceCall {
    pub kind: VoiceCallKind,
    pub agent_id: String,
    pub agent_name: String,
    pub session_id: String,
    pub reason: String,
    pub opening_line: String,
    pub urgency: VoiceCallUrgency,
    pub timeout_secs: u64,
    pub group_id: Option<String>,
    pub group_name: Option<String>,
    pub room_id: Option<String>,
    pub participant_count: Option<u32>,
}

/// Desktop-pet-only proactive spoken dialogue cue.
///
/// Unlike [`VoiceCallInvite`], this is NEVER broadcast on `/ws` as an incoming phone `voice_call`,
/// never rings mobile devices, and never triggers a missed-call warning notice on timeout.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PetProactiveCue {
    pub id: String,
    pub agent_id: String,
    pub agent_name: String,
    pub session_id: String,
    pub reason: String,
    pub opening_line: String,
    pub urgency: VoiceCallUrgency,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone)]
pub struct NewPetProactiveCue {
    pub agent_id: String,
    pub agent_name: String,
    pub session_id: String,
    pub reason: String,
    pub opening_line: String,
    pub urgency: VoiceCallUrgency,
}

impl PetProactiveCue {
    pub fn from_new(req: NewPetProactiveCue) -> Self {
        Self {
            id: format!("pet-proactive-{}", Uuid::new_v4().simple()),
            agent_id: req.agent_id,
            agent_name: req.agent_name,
            session_id: req.session_id,
            reason: req.reason,
            opening_line: req.opening_line,
            urgency: req.urgency,
            created_at: Utc::now(),
        }
    }
}

#[derive(Clone, Default)]
pub struct VoiceCallBroker {
    inner: Arc<Mutex<HashMap<String, VoiceCallInvite>>>,
}

impl VoiceCallBroker {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn create(&self, req: NewVoiceCall) -> VoiceCallInvite {
        let now = Utc::now();
        let timeout = req
            .timeout_secs
            .clamp(MIN_CALL_TIMEOUT_SECS, MAX_CALL_TIMEOUT_SECS);
        let call = VoiceCallInvite {
            call_id: format!("vcall-{}", Uuid::new_v4().simple()),
            kind: req.kind,
            agent_id: req.agent_id,
            agent_name: req.agent_name,
            session_id: req.session_id,
            reason: req.reason,
            opening_line: req.opening_line,
            urgency: req.urgency,
            status: VoiceCallStatus::Ringing,
            created_at: now,
            expires_at: now + chrono::Duration::seconds(timeout as i64),
            resolved_at: None,
            resolved_by: None,
            group_id: req.group_id,
            group_name: req.group_name,
            room_id: req.room_id,
            participant_count: req.participant_count,
        };
        if let Ok(mut map) = self.inner.lock() {
            // Prune resolved entries older than 15 minutes to keep memory bounded
            let cutoff = now - chrono::Duration::minutes(15);
            map.retain(|_, v| {
                v.status == VoiceCallStatus::Ringing || v.resolved_at.is_none_or(|t| t > cutoff)
            });
            map.insert(call.call_id.clone(), call.clone());
        }
        call
    }

    pub fn get(&self, call_id: &str) -> Option<VoiceCallInvite> {
        self.inner
            .lock()
            .ok()
            .and_then(|map| map.get(call_id).cloned())
    }

    pub fn list_active(&self) -> Vec<VoiceCallInvite> {
        let now = Utc::now();
        let Ok(map) = self.inner.lock() else {
            return Vec::new();
        };
        let mut active: Vec<VoiceCallInvite> = map
            .values()
            .filter(|c| c.status == VoiceCallStatus::Ringing && c.expires_at > now)
            .cloned()
            .collect();
        active.sort_by(|a, b| b.created_at.cmp(&a.created_at));
        active
    }

    pub fn transition(
        &self,
        call_id: &str,
        next_status: VoiceCallStatus,
        resolved_by: Option<String>,
    ) -> Option<VoiceCallInvite> {
        let Ok(mut map) = self.inner.lock() else {
            return None;
        };
        let entry = map.get_mut(call_id)?;
        if entry.status != VoiceCallStatus::Ringing {
            return Some(entry.clone());
        }
        entry.status = next_status;
        entry.resolved_at = Some(Utc::now());
        entry.resolved_by = resolved_by;
        Some(entry.clone())
    }

    pub fn timeout_duration(&self, call: &VoiceCallInvite) -> Duration {
        let secs = (call.expires_at - Utc::now()).num_seconds().max(1) as u64;
        Duration::from_secs(secs)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn voice_call_broker_lifecycle() {
        let broker = VoiceCallBroker::new();
        let call = broker.create(NewVoiceCall {
            kind: VoiceCallKind::Hub,
            agent_id: "intelligence-hub".into(),
            agent_name: "智能中枢".into(),
            session_id: "main".into(),
            reason: "磁盘告警需要确认".into(),
            opening_line: "老板，服务器磁盘快满了，我来同步一下处理方案。".into(),
            urgency: VoiceCallUrgency::Urgent,
            timeout_secs: 45,
            group_id: None,
            group_name: None,
            room_id: None,
            participant_count: None,
        });
        assert_eq!(call.status, VoiceCallStatus::Ringing);
        assert_eq!(broker.list_active().len(), 1);

        let answered = broker
            .transition(&call.call_id, VoiceCallStatus::Answered, Some("android".into()))
            .expect("call exists");
        assert_eq!(answered.status, VoiceCallStatus::Answered);
        assert!(broker.list_active().is_empty());

        // Subsequent transitions are idempotent once resolved
        let second = broker
            .transition(&call.call_id, VoiceCallStatus::Declined, None)
            .expect("call exists");
        assert_eq!(second.status, VoiceCallStatus::Answered);
    }
}
