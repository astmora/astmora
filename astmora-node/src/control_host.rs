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
    revoked_sessions: HashSet<String>,
    active_inbound: HashMap<String, ActiveInbound>,
}

/// Host-side standalone remote-control ticket verifier & active session tracker for `astmora-node`.
pub struct StandaloneNodeControlState {
    local_node_id: String,
    inner: Mutex<ControlStateInner>,
}

pub struct InboundControlGuard {
    state: Arc<StandaloneNodeControlState>,
    session_id: String,
}

impl Drop for InboundControlGuard {
    fn drop(&mut self) {
        let mut g = self
            .state
            .inner
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        g.active_inbound.remove(&self.session_id);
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
                revoked_sessions: HashSet::new(),
                active_inbound: HashMap::new(),
            }),
        })
    }

    /// Updates permanent invite version/enabled policy and cancels any live permanent sessions
    /// that fail the new policy, returning their `controller_node_id`s for QUIC eviction.
    pub fn sync_permanent_policy(&self, version: i64, enabled: bool) -> Vec<String> {
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if version > g.permanent_min_version {
            g.permanent_min_version = version;
        }
        g.permanent_enabled = enabled;

        let min_ver = g.permanent_min_version;
        let mut kicked = Vec::new();
        let mut revoked_ids = Vec::new();
        g.active_inbound.retain(|sid, entry| {
            let stale = entry.invite_kind == ControlInviteKind::Permanent
                && (!enabled || entry.invite_version < min_ver);
            if stale {
                let _ = entry.cancel_tx.send(true);
                revoked_ids.push(sid.clone());
                kicked.push(entry.controller_node_id.clone());
                false
            } else {
                true
            }
        });
        for sid in revoked_ids {
            g.revoked_sessions.insert(sid);
        }
        kicked
    }

    pub fn revoke_session(&self, session_id: &str) -> Option<String> {
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        g.revoked_sessions.insert(session_id.to_owned());
        if let Some(entry) = g.active_inbound.remove(session_id) {
            let _ = entry.cancel_tx.send(true);
            return Some(entry.controller_node_id);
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

        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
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
        if p.expires_at <= Utc::now().timestamp() {
            return Err(("ticket_expired", "远控票据已过期，请重新输入邀请码".to_owned()));
        }

        if g.revoked_sessions.contains(&p.session_id) {
            return Err(("session_revoked", "该远控会话已被主机断开".to_owned()));
        }

        if p.invite_kind == ControlInviteKind::Permanent {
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

        let (cancel_tx, cancel_rx) = watch::channel(false);
        g.active_inbound.insert(
            p.session_id.clone(),
            ActiveInbound {
                controller_node_id: p.controller_node_id.clone(),
                invite_kind: p.invite_kind,
                invite_version: p.invite_version,
                cancel_tx,
            },
        );
        let guard = InboundControlGuard {
            state: Arc::clone(self),
            session_id: p.session_id.clone(),
        };
        Ok((guard, cancel_rx))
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
