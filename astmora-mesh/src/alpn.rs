use std::{
    collections::HashMap,
    sync::{Arc, RwLock},
};

use crate::{
    hub_client::{HubClient, HubClientError},
    proto::{PeerRelation, SCOPE_COMPUTE, SCOPE_GROUP, SCOPE_WORKBENCH, SCOPE_XFER},
};

pub const ALPN_PING: &[u8] = b"/astmora/ping/1";
pub const ALPN_WORKBENCH: &[u8] = b"/astmora/workbench/1";
pub const ALPN_XFER: &[u8] = b"/astmora/xfer/1";
pub const ALPN_GROUP: &[u8] = b"/astmora/group/1";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PeerAuthInfo {
    pub remote_node_id: String,
    pub account_id: String,
    pub is_same_account: bool,
    pub scopes: Vec<String>,
}

impl PeerAuthInfo {
    pub fn allows_alpn(&self, alpn: &[u8]) -> bool {
        if self.is_same_account {
            return matches!(alpn, ALPN_PING | ALPN_WORKBENCH | ALPN_XFER | ALPN_GROUP);
        }
        match alpn {
            ALPN_PING => true,
            // `compute` may open the workbench tunnel so catalog / ACP / LLM proxy RPCs
            // can flow. HTTP handlers still reject disk, shell, and every other route.
            ALPN_WORKBENCH => self
                .scopes
                .iter()
                .any(|s| s == SCOPE_WORKBENCH || s == SCOPE_COMPUTE),
            ALPN_XFER => self.scopes.iter().any(|s| s == SCOPE_XFER),
            ALPN_GROUP => self.scopes.iter().any(|s| s == SCOPE_GROUP),
            _ => false,
        }
    }
}

/// Callee-side authorization table synced from `astmora-hub` (`/api/v1/nodes` + `/api/v1/peers/grants`).
#[derive(Clone, Debug, Default)]
pub struct MeshAuthorizer {
    local_node_id: String,
    peers: Arc<RwLock<HashMap<String, PeerAuthInfo>>>,
}

impl MeshAuthorizer {
    pub fn new(local_node_id: impl Into<String>) -> Self {
        Self {
            local_node_id: local_node_id.into(),
            peers: Arc::new(RwLock::new(HashMap::new())),
        }
    }

    pub async fn sync_from_hub(&self, hub: &HubClient) -> Result<(), HubClientError> {
        let nodes = hub.list_nodes().await?;
        let grants = hub.list_grants().await?;

        let mut next: HashMap<String, PeerAuthInfo> = HashMap::new();
        for node in nodes.nodes {
            let is_same = node.relation == PeerRelation::SelfAccount;
            let entry = PeerAuthInfo {
                remote_node_id: node.node_id.clone(),
                account_id: node.account_id,
                is_same_account: is_same,
                scopes: node.scopes,
            };
            next.insert(node.node_id, entry);
        }

        // Merge explicit inbound/outbound active grants to preserve exact granted scopes.
        for grant in grants.grants {
            if grant.revoked_at.is_some() {
                continue;
            }
            let (remote_id, remote_account) = if grant.owner_node_id == self.local_node_id {
                (grant.peer_node_id, grant.peer_account_id)
            } else if grant.peer_node_id == self.local_node_id {
                (grant.owner_node_id, grant.owner_account_id)
            } else {
                continue;
            };
            next.entry(remote_id.clone())
                .and_modify(|existing| {
                    for s in &grant.scopes {
                        if !existing.scopes.contains(s) {
                            existing.scopes.push(s.clone());
                        }
                    }
                })
                .or_insert(PeerAuthInfo {
                    remote_node_id: remote_id,
                    account_id: remote_account,
                    is_same_account: false,
                    scopes: grant.scopes,
                });
        }

        *self.peers.write().unwrap_or_else(|e| e.into_inner()) = next;
        Ok(())
    }

    pub fn authorize(&self, remote_node_id: &str, alpn: &[u8]) -> Option<PeerAuthInfo> {
        let guard = self.peers.read().unwrap_or_else(|e| e.into_inner());
        let info = guard.get(remote_node_id)?;
        if info.allows_alpn(alpn) {
            Some(info.clone())
        } else {
            None
        }
    }

    pub fn is_peer_allowed(&self, remote_node_id: &str) -> bool {
        let guard = self.peers.read().unwrap_or_else(|e| e.into_inner());
        guard.contains_key(remote_node_id)
    }

    pub fn clear(&self) {
        self.peers.write().unwrap_or_else(|e| e.into_inner()).clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn group_peer_allows_xfer_and_group_but_blocks_workbench() {
        let group_peer = PeerAuthInfo {
            remote_node_id: "peer_b".into(),
            account_id: "acc_b".into(),
            is_same_account: false,
            scopes: vec![SCOPE_XFER.into(), SCOPE_GROUP.into()],
        };
        assert!(group_peer.allows_alpn(ALPN_PING));
        assert!(group_peer.allows_alpn(ALPN_XFER));
        assert!(group_peer.allows_alpn(ALPN_GROUP));
        assert!(
            !group_peer.allows_alpn(ALPN_WORKBENCH),
            "group_peer must not gain /astmora/workbench/1 without an explicit workbench grant"
        );
    }

    #[test]
    fn compute_scope_opens_workbench_tunnel_but_not_xfer_or_group() {
        let compute_peer = PeerAuthInfo {
            remote_node_id: "peer_ext".into(),
            account_id: "acc_ext".into(),
            is_same_account: false,
            scopes: vec![SCOPE_COMPUTE.into()],
        };
        assert!(compute_peer.allows_alpn(ALPN_PING));
        assert!(compute_peer.allows_alpn(ALPN_WORKBENCH));
        assert!(!compute_peer.allows_alpn(ALPN_XFER));
        assert!(!compute_peer.allows_alpn(ALPN_GROUP));
    }
}
