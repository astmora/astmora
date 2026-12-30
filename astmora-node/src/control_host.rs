use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, Mutex},
    time::Duration,
};

use astmora_mesh::{
    unseal_for_node, verify_control_ticket, ControlInviteKind, ControlInvitesResponse,
    ControlStreamHandler, EndpointId, PeerAuthInfo, SecretKey, SignedControlTicket,
};
use chrono::Utc;
use serde_json::json;
use tokio::sync::watch;
use tracing::{info, warn};

const REVOKED_SESSION_RETENTION_SECS: i64 = 24 * 3600;
const ONETIME_CLOCK_SKEW_SECS: i64 = 60;
const MAX_TRACKED_SESSIONS: usize = 10_000;

struct ActiveInbound {
    controller_node_id: String,
    invite_kind: ControlInviteKind,
    invite_version: i64,
    cancel_tx: watch::Sender<bool>,
}

struct ControlStateInner {
    hub_signing_key: Option<EndpointId>,
    permanent_min_version: i64,
    permanent_enabled: bool,
    /// `session_id -> retain_until_unix` so revoked session tracking stays bounded over time.
    revoked_sessions: HashMap<String, i64>,
    /// `session_id -> retain_until_unix` of already-consumed `OneTime` tickets (anti-replay).
    consumed_onetime: HashMap<String, i64>,
    next_stream_id: u64,
    /// `session_id -> Vec<(stream_id, ActiveInbound)>` so concurrent streams on the same session
    /// never overwrite each other's cancellation handle.
    active_inbound: HashMap<String, Vec<(u64, ActiveInbound)>>,
    webrtc_handles: HashMap<String, astmora_control::webrtc_host::WebRtcSessionHandle>,
}

fn prune_bounded_ttl_map(map: &mut HashMap<String, i64>, now: i64) {
    map.retain(|_, &mut retain_until| retain_until > now);
    while map.len() >= MAX_TRACKED_SESSIONS {
        if let Some(oldest_key) = map
            .iter()
            .min_by_key(|(_, &until)| until)
            .map(|(k, _)| k.clone())
        {
            map.remove(&oldest_key);
        } else {
            break;
        }
    }
}

/// Host-side standalone remote-control ticket verifier & active session tracker for `astmora-node`.
pub struct StandaloneNodeControlState {
    local_node_id: String,
    inner: Mutex<ControlStateInner>,
}

pub struct InboundControlGuard {
    state: Arc<StandaloneNodeControlState>,
    session_id: String,
    stream_id: u64,
}

impl std::fmt::Debug for InboundControlGuard {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("InboundControlGuard")
            .field("session_id", &self.session_id)
            .field("stream_id", &self.stream_id)
            .finish()
    }
}

impl Drop for InboundControlGuard {
    fn drop(&mut self) {
        let mut g = self
            .state
            .inner
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if let Some(entries) = g.active_inbound.get_mut(&self.session_id) {
            entries.retain(|(id, _)| *id != self.stream_id);
            if entries.is_empty() {
                g.active_inbound.remove(&self.session_id);
            }
        }
    }
}

impl StandaloneNodeControlState {
    pub fn new(local_node_id: String, hub_signing_key: Option<EndpointId>) -> Arc<Self> {
        Arc::new(Self {
            local_node_id,
            inner: Mutex::new(ControlStateInner {
                hub_signing_key,
                permanent_min_version: 1,
                permanent_enabled: true,
                revoked_sessions: HashMap::new(),
                consumed_onetime: HashMap::new(),
                next_stream_id: 1,
                active_inbound: HashMap::new(),
                webrtc_handles: HashMap::new(),
            }),
        })
    }

    /// Updates permanent invite version/enabled policy and cancels any live permanent sessions
    /// that fail the new policy, returning their `controller_node_id`s for QUIC eviction.
    pub fn sync_permanent_policy(&self, version: i64, enabled: bool) -> Vec<String> {
        let now = Utc::now().timestamp();
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        prune_bounded_ttl_map(&mut g.revoked_sessions, now);
        if version > g.permanent_min_version {
            g.permanent_min_version = version;
        }
        g.permanent_enabled = enabled;

        let min_ver = g.permanent_min_version;
        let mut kicked_set = HashSet::new();
        let mut revoked_ids = Vec::new();
        g.active_inbound.retain(|sid, entries| {
            let mut any_revoked = false;
            entries.retain(|(_, entry)| {
                let stale = entry.invite_kind == ControlInviteKind::Permanent
                    && (!enabled || entry.invite_version < min_ver);
                if stale {
                    let _ = entry.cancel_tx.send(true);
                    kicked_set.insert(entry.controller_node_id.clone());
                    any_revoked = true;
                    false
                } else {
                    true
                }
            });
            if any_revoked {
                revoked_ids.push(sid.clone());
            }
            !entries.is_empty()
        });
        let retain_until = now.saturating_add(REVOKED_SESSION_RETENTION_SECS);
        for sid in revoked_ids {
            g.revoked_sessions.insert(sid, retain_until);
        }
        kicked_set.into_iter().collect()
    }

    pub fn revoke_session(&self, session_id: &str) -> Option<String> {
        let now = Utc::now().timestamp();
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        prune_bounded_ttl_map(&mut g.revoked_sessions, now);
        g.revoked_sessions.insert(
            session_id.to_owned(),
            now.saturating_add(REVOKED_SESSION_RETENTION_SECS),
        );
        if let Some(entries) = g.active_inbound.remove(session_id) {
            let mut controller_id = None;
            for (_, entry) in entries {
                let _ = entry.cancel_tx.send(true);
                if controller_id.is_none() {
                    controller_id = Some(entry.controller_node_id);
                }
            }
            return controller_id;
        }
        None
    }

    pub fn verify_and_enter_inbound(
        self: &Arc<Self>,
        peer_auth: &PeerAuthInfo,
        auth_payload: &[u8],
    ) -> Result<(InboundControlGuard, watch::Receiver<bool>), (&'static str, String)> {
        let ticket: SignedControlTicket = serde_json::from_slice(auth_payload)
            .map_err(|_| ("invalid_ticket", "远控票据格式无效".to_owned()))?;

        let now = Utc::now().timestamp();
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        prune_bounded_ttl_map(&mut g.revoked_sessions, now);
        prune_bounded_ttl_map(&mut g.consumed_onetime, now);

        let Some(signing_key) = g.hub_signing_key else {
            return Err((
                "hub_key_missing",
                "本机尚未获取 Hub 验签公钥，无法校验远控票据".to_owned(),
            ));
        };

        verify_control_ticket(&signing_key, &ticket)
            .map_err(|_| ("invalid_signature", "远控票据 Hub 签名校验失败".to_owned()))?;

        let p = &ticket.payload;
        if p.host_node_id != self.local_node_id {
            return Err(("wrong_host", "远控票据目标主机不匹配".to_owned()));
        }
        if p.controller_node_id != peer_auth.remote_node_id {
            return Err((
                "wrong_controller",
                "远控票据控制端身份与当前连接不匹配".to_owned(),
            ));
        }
        if p.expires_at <= now {
            return Err(("ticket_expired", "远控票据已过期，请重新输入邀请码".to_owned()));
        }

        if g.revoked_sessions.contains_key(&p.session_id) {
            return Err(("session_revoked", "该远控会话已被主机断开".to_owned()));
        }

        match p.invite_kind {
            ControlInviteKind::OneTime => {
                if g.consumed_onetime.contains_key(&p.session_id) {
                    return Err((
                        "onetime_ticket_reused",
                        "一次性远控票据已被使用，请重新获取邀请码".to_owned(),
                    ));
                }
                g.consumed_onetime.insert(
                    p.session_id.clone(),
                    p.expires_at.saturating_add(ONETIME_CLOCK_SKEW_SECS),
                );
            }
            ControlInviteKind::Permanent => {
                if !g.permanent_enabled {
                    return Err(("permanent_disabled", "主机已停用永久远控邀请码".to_owned()));
                }
                if p.invite_version < g.permanent_min_version {
                    return Err((
                        "permanent_refreshed",
                        "主机的永久远控邀请码已手动刷新，旧票据已失效".to_owned(),
                    ));
                }
            }
        }

        let (cancel_tx, cancel_rx) = watch::channel(false);
        let stream_id = g.next_stream_id;
        g.next_stream_id = g.next_stream_id.wrapping_add(1);
        g.active_inbound
            .entry(p.session_id.clone())
            .or_default()
            .push((
                stream_id,
                ActiveInbound {
                    controller_node_id: p.controller_node_id.clone(),
                    invite_kind: p.invite_kind,
                    invite_version: p.invite_version,
                    cancel_tx,
                },
            ));
        let guard = InboundControlGuard {
            state: Arc::clone(self),
            session_id: p.session_id.clone(),
            stream_id,
        };
        Ok((guard, cancel_rx))
    }

    /// Verifies a Hub-signed ticket for a WebRTC P2P browser offer without immediately burning a
    /// `OneTime` ticket before ICE/DTLS connects (so automatic Hub fallback works if NAT blocks UDP).
    /// Call [`Self::mark_onetime_consumed`] inside `on_connected` once the DataChannel opens.
    pub fn verify_webrtc_offer(
        self: &Arc<Self>,
        ticket: &SignedControlTicket,
    ) -> Result<(InboundControlGuard, watch::Receiver<bool>), (&'static str, String)> {
        let now = Utc::now().timestamp();
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        prune_bounded_ttl_map(&mut g.revoked_sessions, now);
        prune_bounded_ttl_map(&mut g.consumed_onetime, now);

        let Some(signing_key) = g.hub_signing_key else {
            return Err((
                "hub_key_missing",
                "本机尚未获取 Hub 验签公钥，无法校验远控票据".to_owned(),
            ));
        };

        verify_control_ticket(&signing_key, ticket)
            .map_err(|_| ("invalid_signature", "远控票据 Hub 签名校验失败".to_owned()))?;

        let p = &ticket.payload;
        if p.host_node_id != self.local_node_id {
            return Err(("wrong_host", "远控票据目标主机不匹配".to_owned()));
        }
        if p.expires_at <= now {
            return Err(("ticket_expired", "远控票据已过期，请重新输入邀请码".to_owned()));
        }
        if g.revoked_sessions.contains_key(&p.session_id) {
            return Err(("session_revoked", "该远控会话已被主机断开".to_owned()));
        }
        match p.invite_kind {
            ControlInviteKind::OneTime => {
                if g.consumed_onetime.contains_key(&p.session_id) {
                    return Err((
                        "onetime_ticket_reused",
                        "一次性远控票据已被使用，请重新获取邀请码".to_owned(),
                    ));
                }
            }
            ControlInviteKind::Permanent => {
                if !g.permanent_enabled {
                    return Err(("permanent_disabled", "主机已停用永久远控邀请码".to_owned()));
                }
                if p.invite_version < g.permanent_min_version {
                    return Err((
                        "permanent_refreshed",
                        "主机的永久远控邀请码已手动刷新，旧票据已失效".to_owned(),
                    ));
                }
            }
        }

        let (cancel_tx, cancel_rx) = watch::channel(false);
        let stream_id = g.next_stream_id;
        g.next_stream_id = g.next_stream_id.wrapping_add(1);
        g.active_inbound
            .entry(p.session_id.clone())
            .or_default()
            .push((
                stream_id,
                ActiveInbound {
                    controller_node_id: p.controller_node_id.clone(),
                    invite_kind: p.invite_kind,
                    invite_version: p.invite_version,
                    cancel_tx,
                },
            ));
        let guard = InboundControlGuard {
            state: Arc::clone(self),
            session_id: p.session_id.clone(),
            stream_id,
        };
        Ok((guard, cancel_rx))
    }

    pub fn mark_onetime_consumed(&self, session_id: &str, expires_at: i64) -> Result<(), String> {
        let now = Utc::now().timestamp();
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        prune_bounded_ttl_map(&mut g.consumed_onetime, now);
        if g.consumed_onetime.contains_key(session_id) {
            return Err("一次性远控票据已被使用，请重新获取邀请码".to_owned());
        }
        g.consumed_onetime.insert(
            session_id.to_owned(),
            expires_at.saturating_add(ONETIME_CLOCK_SKEW_SECS),
        );
        Ok(())
    }

    pub fn insert_webrtc_handle(
        &self,
        signal_id: String,
        handle: astmora_control::webrtc_host::WebRtcSessionHandle,
    ) {
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        g.webrtc_handles.insert(signal_id, handle);
    }

    pub fn get_webrtc_handle(
        &self,
        signal_id: &str,
    ) -> Option<astmora_control::webrtc_host::WebRtcSessionHandle> {
        let g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        g.webrtc_handles.get(signal_id).cloned()
    }

    pub fn remove_webrtc_handle(
        &self,
        signal_id: &str,
    ) -> Option<astmora_control::webrtc_host::WebRtcSessionHandle> {
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        g.webrtc_handles.remove(signal_id)
    }
}

async fn write_control_error<W: tokio::io::AsyncWrite + Unpin>(
    send: &mut W,
    tag: u8,
    code: &str,
    message: &str,
) {
    use tokio::io::AsyncWriteExt as _;
    if tag == astmora_control::FRAME_RPC_REQ {
        let resp = astmora_control::ControlRpcResponse::err(message);
        if let Ok(bytes) = serde_json::to_vec(&resp) {
            let _ = astmora_control::write_control_frame(
                send,
                astmora_control::FRAME_RPC_RESP,
                &bytes,
            )
            .await;
        }
    } else {
        let ev = json!({
            "type": "error",
            "code": code,
            "fatal": true,
            "message": message,
        });
        if let Ok(bytes) = serde_json::to_vec(&ev) {
            let _ = astmora_control::write_control_frame(
                send,
                astmora_control::FRAME_STREAM_EVENT,
                &bytes,
            )
            .await;
        }
    }
    let _ = send.shutdown().await;
}

/// Builds the `/astmora/control/1` stream handler for `astmora-node --features remote-control`:
/// 1. `FRAME_CONTROL_AUTH` -> verifies Hub Ed25519 signed ticket (standalone invite code).
/// 2. `is_control_ticket_pending` without `FRAME_CONTROL_AUTH` -> fail-closed reject.
/// 3. `peer_auth.is_zero_auth_control()` (same account or same Mesh group) -> zero-auth handoff.
/// 4. Cross-group peer without ticket -> fail-closed deny (headless node has no approval popup).
pub fn build_control_handler(state: Arc<StandaloneNodeControlState>) -> ControlStreamHandler {
    Arc::new(move |peer_auth, mut send, mut recv| {
        let state = Arc::clone(&state);
        Box::pin(async move {
            let (tag, payload) = match astmora_control::read_control_frame(&mut recv).await {
                Ok(pair) => pair,
                Err(_) => return,
            };

            if tag == astmora_control::FRAME_CONTROL_AUTH {
                match state.verify_and_enter_inbound(&peer_auth, &payload) {
                    Ok((_guard, mut cancel_rx)) => {
                        let next = match tokio::time::timeout(
                            Duration::from_secs(10),
                            astmora_control::read_control_frame(&mut recv),
                        )
                        .await
                        {
                            Ok(Ok(pair)) => pair,
                            _ => return,
                        };
                        let (next_tag, next_payload) = next;
                        tokio::select! {
                            biased;
                            _ = async {
                                while !*cancel_rx.borrow() {
                                    if cancel_rx.changed().await.is_err() {
                                        break;
                                    }
                                }
                            } => {}
                            _ = astmora_control::handle_control_stream_with_initial_frame(
                                send,
                                recv,
                                next_tag,
                                next_payload,
                            ) => {}
                        }
                        return;
                    }
                    Err((code, msg)) => {
                        let follow_tag = tokio::time::timeout(
                            Duration::from_millis(500),
                            astmora_control::read_control_frame(&mut recv),
                        )
                        .await
                        .ok()
                        .and_then(Result::ok)
                        .map(|(t, _)| t)
                        .unwrap_or(astmora_control::FRAME_STREAM_START);
                        write_control_error(&mut send, follow_tag, code, &msg).await;
                        return;
                    }
                }
            }

            if peer_auth.is_control_ticket_pending {
                write_control_error(
                    &mut send,
                    tag,
                    "ticket_required",
                    "需要有效的远控邀请码票据才能建立远程控制连接",
                )
                .await;
                return;
            }

            if peer_auth.is_zero_auth_control() {
                astmora_control::handle_control_stream_with_initial_frame(send, recv, tag, payload)
                    .await;
                return;
            }

            write_control_error(
                &mut send,
                tag,
                "consent_unavailable",
                "轻量节点无交互审批弹窗，请先加入同一 Mesh 分组或使用独立远控邀请码",
            )
            .await;
        })
    })
}

pub fn unseal_control_code(
    secret_key: &SecretKey,
    kind: ControlInviteKind,
    sealed: Option<&str>,
) -> Option<String> {
    let sealed = sealed?;
    let aad = match kind {
        ControlInviteKind::OneTime => b"control_invite:one_time".as_slice(),
        ControlInviteKind::Permanent => b"control_invite:permanent".as_slice(),
    };
    let bytes = unseal_for_node(secret_key, aad, sealed).ok()?;
    String::from_utf8(bytes).ok()
}

pub fn log_rotated_invite(
    secret_key: &SecretKey,
    kind: ControlInviteKind,
    invites: &ControlInvitesResponse,
) {
    match kind {
        ControlInviteKind::OneTime => {
            if let Some(ref ot) = invites.one_time {
                if let Some(code) =
                    unseal_control_code(secret_key, ControlInviteKind::OneTime, ot.code_sealed.as_deref())
                {
                    info!(
                        version = ot.version,
                        one_time_code = %code,
                        "new auto-rotated one-time remote control invite code ready"
                    );
                }
            }
        }
        ControlInviteKind::Permanent => {
            if let Some(ref perm) = invites.permanent {
                if let Some(code) = unseal_control_code(
                    secret_key,
                    ControlInviteKind::Permanent,
                    perm.code_sealed.as_deref(),
                ) {
                    info!(
                        version = perm.version,
                        enabled = perm.enabled,
                        permanent_code = %code,
                        "permanent remote control invite code updated"
                    );
                } else {
                    warn!("permanent remote control invite rotated but could not be unsealed locally");
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use astmora_mesh::{sign_control_ticket, ControlTicketPayload};

    fn make_peer_auth(remote_node_id: &str) -> PeerAuthInfo {
        PeerAuthInfo {
            remote_node_id: remote_node_id.to_owned(),
            account_id: "acct-guest".to_owned(),
            is_same_account: false,
            is_same_mesh_group: false,
            is_control_ticket_pending: true,
            is_group_voice_pending: false,
            is_hubnet_pending: false,
            scopes: Vec::new(),
        }
    }

    fn signed_ticket_bytes(
        hub_sk: &SecretKey,
        session_id: &str,
        host_node_id: &str,
        controller_node_id: &str,
        kind: ControlInviteKind,
        version: i64,
    ) -> Vec<u8> {
        let now = Utc::now().timestamp();
        let payload = ControlTicketPayload {
            session_id: session_id.to_owned(),
            host_node_id: host_node_id.to_owned(),
            controller_node_id: controller_node_id.to_owned(),
            controller_name: "guest".to_owned(),
            invite_id: "inv-1".to_owned(),
            invite_kind: kind,
            invite_version: version,
            issued_at: now - 5,
            expires_at: now + 3600,
        };
        let signed = sign_control_ticket(hub_sk, payload);
        serde_json::to_vec(&signed).expect("serialize ticket")
    }

    #[test]
    fn onetime_ticket_cannot_be_replayed() {
        let hub_sk = SecretKey::from_bytes(&[7u8; 32]);
        let host_id = "host-node-1";
        let ctrl_id = "ctrl-node-1";
        let state = StandaloneNodeControlState::new(host_id.to_owned(), Some(hub_sk.public()));
        let peer = make_peer_auth(ctrl_id);
        let bytes = signed_ticket_bytes(
            &hub_sk,
            "cs-ot-1",
            host_id,
            ctrl_id,
            ControlInviteKind::OneTime,
            1,
        );

        let (guard, _rx) = state
            .verify_and_enter_inbound(&peer, &bytes)
            .expect("first use of one-time ticket should succeed");
        drop(guard);

        let (code, _) = state
            .verify_and_enter_inbound(&peer, &bytes)
            .expect_err("replayed one-time ticket must be rejected");
        assert_eq!(code, "onetime_ticket_reused");
    }

    #[test]
    fn concurrent_streams_survive_sibling_drop_and_all_cancel_on_revoke() {
        let hub_sk = SecretKey::from_bytes(&[9u8; 32]);
        let host_id = "host-node-2";
        let ctrl_id = "ctrl-node-2";
        let state = StandaloneNodeControlState::new(host_id.to_owned(), Some(hub_sk.public()));
        let peer = make_peer_auth(ctrl_id);
        let bytes = signed_ticket_bytes(
            &hub_sk,
            "cs-perm-1",
            host_id,
            ctrl_id,
            ControlInviteKind::Permanent,
            1,
        );

        let (g1, rx1) = state
            .verify_and_enter_inbound(&peer, &bytes)
            .expect("stream 1");
        let (g2, rx2) = state
            .verify_and_enter_inbound(&peer, &bytes)
            .expect("stream 2");
        let (g3, rx3) = state
            .verify_and_enter_inbound(&peer, &bytes)
            .expect("stream 3");

        // Dropping stream 2 must NOT remove stream 1 or stream 3 from active_inbound!
        drop(g2);
        assert!(!*rx1.borrow());
        assert!(!*rx3.borrow());

        // Revoking the session cancels BOTH remaining streams (g1 and g3)!
        let kicked = state.revoke_session("cs-perm-1");
        assert_eq!(kicked.as_deref(), Some(ctrl_id));
        assert!(*rx1.borrow(), "stream 1 must be cancelled");
        assert!(*rx3.borrow(), "stream 3 must be cancelled");
        let _ = (g1, g3, rx2);
    }
}
