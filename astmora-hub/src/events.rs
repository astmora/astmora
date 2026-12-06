use std::{
    collections::HashMap,
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, RwLock,
    },
};

use astmora_mesh::proto::HubBellEvent;
use tokio::sync::mpsc;

/// In-memory per-node WebSocket bell router for lightweight `WS /api/v1/events`.
/// Strictly delivers compact signal frames (`MentionBell`, `GroupActivity`, `DeviceRevoked`, `Ping`)
/// with zero chat/task body text.
#[derive(Clone, Default)]
pub struct EventBellHub {
    next_id: Arc<AtomicU64>,
    subscribers: Arc<RwLock<HashMap<String, Vec<(u64, mpsc::UnboundedSender<HubBellEvent>)>>>>,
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
}
