use std::{
    collections::HashMap,
    sync::{Arc, RwLock},
};

use crate::{
    hub_client::{HubClient, HubClientError},
    proto::{
        PeerRelation, SCOPE_COMPUTE, SCOPE_CONTROL, SCOPE_GROUP, SCOPE_WORKBENCH, SCOPE_XFER,
    },
};

pub const ALPN_PING: &[u8] = b"/astmora/ping/1";
pub const ALPN_WORKBENCH: &[u8] = b"/astmora/workbench/1";
pub const ALPN_XFER: &[u8] = b"/astmora/xfer/1";
pub const ALPN_GROUP: &[u8] = b"/astmora/group/1";
/// Real-time P2P group voice call ALPN (QUIC datagrams for audio + bi-stream for room handshake).
pub const ALPN_GROUP_VOICE: &[u8] = b"/astmora/group-voice/1";
pub const ALPN_CONTROL: &[u8] = b"/astmora/control/1";
/// Encrypted P2P TCP port forwarding ALPN (trusted same-account or same-Mesh-group peers only).
pub const ALPN_FWD: &[u8] = b"/astmora/fwd/1";
/// Optional L3 virtual TUN IPv4 overlay forwarding ALPN (trusted same-account or same-Mesh-group peers only).
pub const ALPN_TUN: &[u8] = b"/astmora/tun/1";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PeerAuthInfo {
    pub remote_node_id: String,
    pub account_id: String,
    pub is_same_account: bool,
    pub is_same_mesh_group: bool,
    /// True when an external peer (not in Mesh discovery) dialed `/astmora/control/1`
    /// and must present a Hub-signed `SignedControlTicket` in `FRAME_CONTROL_AUTH`.
    pub is_control_ticket_pending: bool,
    /// True when an external group member (without a direct Mesh peer grant) dialed
    /// `/astmora/group-voice/1` and must be verified against active group membership on handshake.
    pub is_group_voice_pending: bool,
    pub scopes: Vec<String>,
}

impl PeerAuthInfo {
    /// Same-account or shared device mesh-group peers enjoy full trusted mesh privileges
    /// (zero-auth remote control + zero-auth host switching / workbench).
    pub fn is_trusted_mesh(&self) -> bool {
        self.is_same_account || self.is_same_mesh_group
    }

    /// Same-account or same device mesh-group devices enjoy zero-authorization remote control.
    pub fn is_zero_auth_control(&self) -> bool {
        self.is_trusted_mesh()
    }

    /// Cross-group / different-account devices MUST request interactive click-to-confirm
    /// authorization on the controlled host before any screen frame or input is allowed
    /// (unless authenticated via an explicit standalone remote-control invite ticket).
    pub fn requires_control_consent(&self) -> bool {
        !self.is_trusted_mesh() && !self.is_control_ticket_pending
    }

    pub fn allows_alpn(&self, alpn: &[u8]) -> bool {
        if self.is_control_ticket_pending {
            return alpn == ALPN_CONTROL;
        }
        if self.is_group_voice_pending {
            return alpn == ALPN_GROUP_VOICE;
        }
        if self.is_trusted_mesh() {
            return matches!(
                alpn,
                ALPN_PING
                    | ALPN_WORKBENCH
                    | ALPN_XFER
                    | ALPN_GROUP
                    | ALPN_GROUP_VOICE
                    | ALPN_CONTROL
                    | ALPN_FWD
                    | ALPN_TUN
            );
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
            ALPN_GROUP | ALPN_GROUP_VOICE => self.scopes.iter().any(|s| s == SCOPE_GROUP),
            // Known cross-group peers (`group`, `workbench`, `xfer`, or explicit `control`)
            // may open `/astmora/control/1` ONLY to enter the callee's fail-closed interactive
            // click-to-confirm approval gate. Pure `compute`-share peers remain isolated.
            ALPN_CONTROL => self.scopes.iter().any(|s| {
                s == SCOPE_CONTROL
                    || s == SCOPE_GROUP
                    || s == SCOPE_WORKBENCH
                    || s == SCOPE_XFER
            }),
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
            let is_mesh_grp = node.relation == PeerRelation::MeshGroup;
            let entry = PeerAuthInfo {
                remote_node_id: node.node_id.clone(),
                account_id: node.account_id,
                is_same_account: is_same,
                is_same_mesh_group: is_mesh_grp,
                is_control_ticket_pending: false,
                is_group_voice_pending: false,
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
                    is_same_mesh_group: false,
                    is_control_ticket_pending: false,
                    is_group_voice_pending: false,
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
            is_same_mesh_group: false,
            is_control_ticket_pending: false,
            is_group_voice_pending: false,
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
    fn mesh_group_peer_enjoys_zero_auth_control_and_workbench() {
        let mesh_peer = PeerAuthInfo {
            remote_node_id: "mesh_b".into(),
            account_id: "acc_other".into(),
            is_same_account: false,
            is_same_mesh_group: true,
            is_control_ticket_pending: false,
            is_group_voice_pending: false,
            scopes: vec![],
        };
        assert!(mesh_peer.is_trusted_mesh());
        assert!(mesh_peer.is_zero_auth_control());
        assert!(!mesh_peer.requires_control_consent());
        assert!(mesh_peer.allows_alpn(ALPN_PING));
        assert!(mesh_peer.allows_alpn(ALPN_WORKBENCH));
        assert!(mesh_peer.allows_alpn(ALPN_CONTROL));
        assert!(mesh_peer.allows_alpn(ALPN_XFER));
    }

    #[test]
    fn control_ticket_pending_peer_only_allows_control_alpn() {
        let ticket_peer = PeerAuthInfo {
            remote_node_id: "ext_b".into(),
            account_id: String::new(),
            is_same_account: false,
            is_same_mesh_group: false,
            is_control_ticket_pending: true,
            is_group_voice_pending: false,
            scopes: vec![],
        };
        assert!(!ticket_peer.is_trusted_mesh());
        assert!(!ticket_peer.is_zero_auth_control());
        assert!(!ticket_peer.requires_control_consent());
        assert!(ticket_peer.allows_alpn(ALPN_CONTROL));
        assert!(!ticket_peer.allows_alpn(ALPN_WORKBENCH));
        assert!(!ticket_peer.allows_alpn(ALPN_XFER));
        assert!(!ticket_peer.allows_alpn(ALPN_GROUP));
        assert!(!ticket_peer.allows_alpn(ALPN_PING));
    }

    #[test]
    fn compute_scope_opens_workbench_tunnel_but_not_xfer_or_group() {
        let compute_peer = PeerAuthInfo {
            remote_node_id: "peer_ext".into(),
            account_id: "acc_ext".into(),
            is_same_account: false,
            is_same_mesh_group: false,
            is_control_ticket_pending: false,
            is_group_voice_pending: false,
            scopes: vec![SCOPE_COMPUTE.into()],
        };
        assert!(compute_peer.allows_alpn(ALPN_PING));
        assert!(compute_peer.allows_alpn(ALPN_WORKBENCH));
        assert!(!compute_peer.allows_alpn(ALPN_XFER));
        assert!(!compute_peer.allows_alpn(ALPN_GROUP));
        assert!(!compute_peer.allows_alpn(ALPN_CONTROL));
    }

    #[test]
    fn control_alpn_zero_auth_for_same_account_and_consent_for_cross_group() {
        let self_peer = PeerAuthInfo {
            remote_node_id: "self_b".into(),
            account_id: "acc_a".into(),
            is_same_account: true,
            is_same_mesh_group: false,
            is_control_ticket_pending: false,
            is_group_voice_pending: false,
            scopes: vec![],
        };
        assert!(self_peer.allows_alpn(ALPN_CONTROL));
        assert!(self_peer.is_zero_auth_control());
        assert!(!self_peer.requires_control_consent());

        let group_peer = PeerAuthInfo {
            remote_node_id: "peer_grp".into(),
            account_id: "acc_b".into(),
            is_same_account: false,
            is_same_mesh_group: false,
            is_control_ticket_pending: false,
            is_group_voice_pending: false,
            scopes: vec![SCOPE_XFER.into(), SCOPE_GROUP.into()],
        };
        assert!(group_peer.allows_alpn(ALPN_CONTROL));
        assert!(!group_peer.is_zero_auth_control());
        assert!(group_peer.requires_control_consent());
        assert!(!group_peer.allows_alpn(ALPN_WORKBENCH));

        let control_peer = PeerAuthInfo {
            remote_node_id: "peer_ctrl".into(),
            account_id: "acc_b".into(),
            is_same_account: false,
            is_same_mesh_group: false,
            is_control_ticket_pending: false,
            is_group_voice_pending: false,
            scopes: vec![SCOPE_CONTROL.into()],
        };
        assert!(control_peer.allows_alpn(ALPN_CONTROL));
        assert!(control_peer.requires_control_consent());
        assert!(!control_peer.allows_alpn(ALPN_WORKBENCH));

        let wb_peer = PeerAuthInfo {
            remote_node_id: "peer_wb".into(),
            account_id: "acc_c".into(),
            is_same_account: false,
            is_same_mesh_group: false,
            is_control_ticket_pending: false,
            is_group_voice_pending: false,
            scopes: vec![SCOPE_WORKBENCH.into()],
        };
        assert!(wb_peer.allows_alpn(ALPN_CONTROL));
        assert!(wb_peer.requires_control_consent());

        let compute_only = PeerAuthInfo {
            remote_node_id: "peer_compute".into(),
            account_id: "acc_d".into(),
            is_same_account: false,
            is_same_mesh_group: false,
            is_control_ticket_pending: false,
            is_group_voice_pending: false,
            scopes: vec![SCOPE_COMPUTE.into()],
        };
        assert!(!compute_only.allows_alpn(ALPN_CONTROL));
        assert!(compute_only.requires_control_consent());
    }

    #[test]
    fn fwd_alpn_requires_trusted_mesh_membership() {
        let same_account = PeerAuthInfo {
            remote_node_id: "self_b".into(),
            account_id: "acc_a".into(),
            is_same_account: true,
            is_same_mesh_group: false,
            is_control_ticket_pending: false,
            is_group_voice_pending: false,
            scopes: vec![],
        };
        assert!(same_account.allows_alpn(ALPN_FWD));
        assert!(same_account.allows_alpn(ALPN_TUN));

        let same_group = PeerAuthInfo {
            remote_node_id: "grp_b".into(),
            account_id: "acc_b".into(),
            is_same_account: false,
            is_same_mesh_group: true,
            is_control_ticket_pending: false,
            is_group_voice_pending: false,
            scopes: vec![],
        };
        assert!(same_group.allows_alpn(ALPN_FWD));
        assert!(same_group.allows_alpn(ALPN_TUN));

        let granted_peer = PeerAuthInfo {
            remote_node_id: "peer_ext".into(),
            account_id: "acc_c".into(),
            is_same_account: false,
            is_same_mesh_group: false,
            is_control_ticket_pending: false,
            is_group_voice_pending: false,
            scopes: vec![
                SCOPE_WORKBENCH.into(),
                SCOPE_XFER.into(),
                SCOPE_GROUP.into(),
                SCOPE_CONTROL.into(),
            ],
        };
        assert!(
            !granted_peer.allows_alpn(ALPN_FWD),
            "ALPN_FWD must be strictly limited to trusted same-account or same-Mesh-group peers"
        );
        assert!(
            !granted_peer.allows_alpn(ALPN_TUN),
            "ALPN_TUN must be strictly limited to trusted same-account or same-Mesh-group peers"
        );

        let ticket_peer = PeerAuthInfo {
            remote_node_id: "rc_guest".into(),
            account_id: String::new(),
            is_same_account: false,
            is_same_mesh_group: false,
            is_control_ticket_pending: true,
            is_group_voice_pending: false,
            scopes: vec![],
        };
        assert!(!ticket_peer.allows_alpn(ALPN_FWD));
        assert!(!ticket_peer.allows_alpn(ALPN_TUN));
    }

    #[test]
    fn group_voice_alpn_allows_group_scope_and_pending_group_members() {
        let pending_peer = PeerAuthInfo {
            remote_node_id: "grp_member".into(),
            account_id: String::new(),
            is_same_account: false,
            is_same_mesh_group: false,
            is_control_ticket_pending: false,
            is_group_voice_pending: true,
            scopes: vec![],
        };
        assert!(pending_peer.allows_alpn(ALPN_GROUP_VOICE));
        assert!(!pending_peer.allows_alpn(ALPN_CONTROL));
        assert!(!pending_peer.allows_alpn(ALPN_WORKBENCH));
        assert!(!pending_peer.allows_alpn(ALPN_FWD));
    }
}
