use std::{
    collections::HashMap,
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, RwLock,
    },
};

use astmora_mesh::proto::{GroupTypingState, HubBellEvent};
use chrono::{DateTime, Duration, Utc};
use tokio::sync::mpsc;

#[derive(Clone, Debug, Default)]
pub struct GroupTypingActivity {
    pub search_count: Option<u32>,
    pub tool_count: Option<u32>,
    pub active_tool: Option<String>,
    pub started_at: Option<String>,
}

#[derive(Clone, Debug)]
struct ActiveTypingEntry {
    agent_name: String,
    seq: Option<i64>,
    updated_at: DateTime<Utc>,
    expires_at: DateTime<Utc>,
    search_count: Option<u32>,
    tool_count: Option<u32>,
    active_tool: Option<String>,
    started_at: Option<String>,
}

/// In-memory per-node WebSocket bell router for lightweight `WS /api/v1/events`.
/// Strictly delivers compact signal frames (`MentionBell`, `GroupActivity`, `AgentTyping`,
/// `DeviceRevoked`, `Ping`) with zero chat/task body text.
#[derive(Clone, Default)]
pub struct EventBellHub {
    next_id: Arc<AtomicU64>,
    subscribers: Arc<RwLock<HashMap<String, Vec<(u64, mpsc::UnboundedSender<HubBellEvent>)>>>>,
    typing: Arc<RwLock<HashMap<(String, String, String), ActiveTypingEntry>>>,
}

pub struct BellSubscription {
    hub: EventBellHub,
    node_id: String,
    sub_id: u64,
    rx: mpsc::UnboundedReceiver<HubBellEvent>,
}

impl BellSubscription {
    pub async fn recv(&mut self) -> Option<HubBellEvent> {
        self.rx.recv().await
    }
}

impl Drop for BellSubscription {
    fn drop(&mut self) {
        self.hub.unsubscribe(&self.node_id, self.sub_id);
    }
}

impl EventBellHub {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn subscribe(&self, node_id: &str) -> BellSubscription {
        let sub_id = self.next_id.fetch_add(1, Ordering::Relaxed) + 1;
        let (tx, rx) = mpsc::unbounded_channel();
        let mut guard = self.subscribers.write().unwrap_or_else(|e| e.into_inner());
        guard
            .entry(node_id.to_owned())
            .or_default()
            .push((sub_id, tx));
        BellSubscription {
            hub: self.clone(),
            node_id: node_id.to_owned(),
            sub_id,
            rx,
        }
    }

    fn unsubscribe(&self, node_id: &str, sub_id: u64) {
        let mut guard = self.subscribers.write().unwrap_or_else(|e| e.into_inner());
        if let Some(list) = guard.get_mut(node_id) {
            list.retain(|(id, _)| *id != sub_id);
            if list.is_empty() {
                guard.remove(node_id);
            }
        }
    }

    pub fn notify_node(&self, node_id: &str, event: HubBellEvent) {
        let mut guard = self.subscribers.write().unwrap_or_else(|e| e.into_inner());
        let Some(list) = guard.get_mut(node_id) else {
            return;
        };
        list.retain(|(_, tx)| tx.send(event.clone()).is_ok());
        if list.is_empty() {
            guard.remove(node_id);
        }
    }

    pub fn broadcast_revocation(&self, revoked_node_id: &str) {
        let event = HubBellEvent::DeviceRevoked {
            node_id: revoked_node_id.to_owned(),
        };
        let mut guard = self.subscribers.write().unwrap_or_else(|e| e.into_inner());
        guard.retain(|_, list| {
            list.retain(|(_, tx)| tx.send(event.clone()).is_ok());
            !list.is_empty()
        });
    }

    #[allow(clippy::too_many_arguments)]
    pub fn set_group_typing(
        &self,
        group_id: &str,
        node_id: &str,
        agent_id: &str,
        agent_name: &str,
        seq: Option<i64>,
        typing: bool,
        ttl_secs: u64,
        activity: GroupTypingActivity,
        now: DateTime<Utc>,
    ) -> Option<DateTime<Utc>> {
        let mut guard = self.typing.write().unwrap_or_else(|e| e.into_inner());
        if guard.len() > 512 {
            guard.retain(|_, entry| entry.expires_at > now);
        } else {
            guard.retain(|(gid, _, _), entry| gid != group_id || entry.expires_at > now);
        }
        let key = (group_id.to_owned(), node_id.to_owned(), agent_id.to_owned());
        if !typing {
            guard.remove(&key);
            return None;
        }
        let clamped_ttl = if ttl_secs == 0 {
            60
        } else {
            ttl_secs.clamp(10, 180)
        };
        let expires_at = now + Duration::seconds(clamped_ttl as i64);
        let prev = guard.get(&key);
        let started_at = activity
            .started_at
            .or_else(|| prev.and_then(|p| p.started_at.clone()))
            .or_else(|| Some(now.to_rfc3339()));
        guard.insert(
            key,
            ActiveTypingEntry {
                agent_name: agent_name.to_owned(),
                seq,
                updated_at: now,
                expires_at,
                search_count: activity.search_count,
                tool_count: activity.tool_count,
                active_tool: activity.active_tool,
                started_at,
            },
        );
        Some(expires_at)
    }

    pub fn clear_agent_typing(&self, group_id: &str, node_id: &str, agent_id: &str) -> bool {
        let now = Utc::now();
        let mut guard = self.typing.write().unwrap_or_else(|e| e.into_inner());
        let key = (group_id.to_owned(), node_id.to_owned(), agent_id.to_owned());
        guard
            .remove(&key)
            .is_some_and(|entry| entry.expires_at > now)
    }

    pub fn list_group_typing(&self, group_id: &str, now: DateTime<Utc>) -> Vec<GroupTypingState> {
        let mut guard = self.typing.write().unwrap_or_else(|e| e.into_inner());
        guard.retain(|(gid, _, _), entry| gid != group_id || entry.expires_at > now);
        let mut out: Vec<GroupTypingState> = guard
            .iter()
            .filter(|((gid, _, _), _)| gid == group_id)
            .map(|((gid, nid, aid), entry)| GroupTypingState {
                group_id: gid.clone(),
                node_id: nid.clone(),
                agent_id: aid.clone(),
                agent_name: entry.agent_name.clone(),
                seq: entry.seq,
                updated_at: entry.updated_at.to_rfc3339(),
                expires_at: entry.expires_at.to_rfc3339(),
                search_count: entry.search_count,
                tool_count: entry.tool_count,
                active_tool: entry.active_tool.clone(),
                started_at: entry.started_at.clone(),
            })
            .collect();
        out.sort_by(|a, b| {
            a.updated_at
                .cmp(&b.updated_at)
                .then_with(|| a.node_id.cmp(&b.node_id))
                .then_with(|| a.agent_id.cmp(&b.agent_id))
        });
        out
    }
}
