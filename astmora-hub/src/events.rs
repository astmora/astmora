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

const SUBSCRIBER_CHANNEL_CAPACITY: usize = 128;
const MAX_WS_CONNS_PER_NODE: usize = 8;
const MAX_WS_CONNS_GLOBAL: usize = 4096;
const MAX_TYPING_PER_GROUP_NODE: usize = 16;
const MAX_TYPING_GLOBAL: usize = 4096;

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
    subscribers: Arc<RwLock<HashMap<String, Vec<(u64, mpsc::Sender<HubBellEvent>)>>>>,
    typing: Arc<RwLock<HashMap<(String, String, String), ActiveTypingEntry>>>,
}

pub struct BellSubscription {
    hub: EventBellHub,
    node_id: String,
    sub_id: u64,
    rx: mpsc::Receiver<HubBellEvent>,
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

    pub fn active_connection_count(&self) -> usize {
        let guard = self.subscribers.read().unwrap_or_else(|e| e.into_inner());
        guard
            .values()
            .map(|list| list.iter().filter(|(_, tx)| !tx.is_closed()).count())
            .sum()
    }

    pub fn has_active_node(&self, node_id: &str) -> bool {
        let guard = self.subscribers.read().unwrap_or_else(|e| e.into_inner());
        guard
            .get(node_id)
            .is_some_and(|list| list.iter().any(|(_, tx)| !tx.is_closed()))
    }

    pub fn subscribe(&self, node_id: &str) -> Result<BellSubscription, &'static str> {
        let sub_id = self.next_id.fetch_add(1, Ordering::Relaxed) + 1;
        let (tx, rx) = mpsc::channel(SUBSCRIBER_CHANNEL_CAPACITY);
        let mut guard = self.subscribers.write().unwrap_or_else(|e| e.into_inner());

        // Prune dead connections for this node before checking per-node cap.
        if let Some(list) = guard.get_mut(node_id) {
            list.retain(|(_, s)| !s.is_closed());
            if list.len() >= MAX_WS_CONNS_PER_NODE {
                return Err("too many concurrent event stream connections for this device");
            }
        }

        let mut total: usize = guard.values().map(Vec::len).sum();
        if total >= MAX_WS_CONNS_GLOBAL {
            guard.retain(|_, list| {
                list.retain(|(_, s)| !s.is_closed());
                !list.is_empty()
            });
            total = guard.values().map(Vec::len).sum();
            if total >= MAX_WS_CONNS_GLOBAL {
                return Err("hub event stream connection capacity reached");
            }
        }

        guard
            .entry(node_id.to_owned())
            .or_default()
            .push((sub_id, tx));
        Ok(BellSubscription {
            hub: self.clone(),
            node_id: node_id.to_owned(),
            sub_id,
            rx,
        })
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

    /// Immediately drops all active WS bell channels for `node_id` (used on device revocation or
    /// account disable). Dropping the `Sender` causes each socket loop to terminate cleanly after
    /// draining any already-queued frames.
    pub fn disconnect_node(&self, node_id: &str) {
        let mut guard = self.subscribers.write().unwrap_or_else(|e| e.into_inner());
        guard.remove(node_id);
    }

    pub fn notify_node(&self, node_id: &str, event: HubBellEvent) {
        // Fast path: shared read lock when all subscribers are healthy.
        let mut dead_ids: Vec<u64> = Vec::new();
        {
            let guard = self.subscribers.read().unwrap_or_else(|e| e.into_inner());
            let Some(list) = guard.get(node_id) else {
                return;
            };
            for (sub_id, tx) in list {
                if tx.try_send(event.clone()).is_err() {
                    // Drop both closed receivers and stalled slow consumers (bounded queue full).
                    dead_ids.push(*sub_id);
                }
            }
        }
        if !dead_ids.is_empty() {
            let mut guard = self.subscribers.write().unwrap_or_else(|e| e.into_inner());
            if let Some(list) = guard.get_mut(node_id) {
                list.retain(|(id, _)| !dead_ids.contains(id));
                if list.is_empty() {
                    guard.remove(node_id);
                }
            }
        }
    }

    pub fn broadcast_revocation(&self, revoked_node_id: &str) {
        let event = HubBellEvent::DeviceRevoked {
            node_id: revoked_node_id.to_owned(),
        };
        let mut guard = self.subscribers.write().unwrap_or_else(|e| e.into_inner());
        guard.retain(|_, list| {
            list.retain(|(_, tx)| tx.try_send(event.clone()).is_ok());
            !list.is_empty()
        });
        // Close the revoked node's open WS streams right after queuing the revocation bell.
        guard.remove(revoked_node_id);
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
        if !guard.contains_key(&key) {
            if guard.len() >= MAX_TYPING_GLOBAL {
                guard.retain(|_, entry| entry.expires_at > now);
                if guard.len() >= MAX_TYPING_GLOBAL {
                    return None;
                }
            }
            let per_node_count = guard
                .keys()
                .filter(|(gid, nid, _)| gid == group_id && nid == node_id)
                .count();
            if per_node_count >= MAX_TYPING_PER_GROUP_NODE {
                return None;
            }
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
