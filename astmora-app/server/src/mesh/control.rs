use super::*;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TrustedControlPeer {
    pub node_id: String,
    pub name: String,
    pub account_id: String,
    pub trusted_at: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ControlConsentError {
    Denied(Option<String>),
    TimedOut,
    Unavailable(String),
}

impl ControlConsentError {
    pub fn code(&self) -> &'static str {
        match self {
            Self::Denied(_) => "approval_denied",
            Self::TimedOut => "approval_timeout",
            Self::Unavailable(_) => "approval_unavailable",
        }
    }

    pub fn message(&self) -> String {
        match self {
            Self::Denied(Some(reason)) if !reason.trim().is_empty() => {
                format!("对方已拒绝远程控制授权：{}", reason.trim())
            }
            Self::Denied(_) => "对方已拒绝远程控制授权".to_owned(),
            Self::TimedOut => "等待对方点击确认远程控制授权超时（60秒）".to_owned(),
            Self::Unavailable(msg) => msg.clone(),
        }
    }
}

/// RAII lease holding an active `allow_once` live stream slot for a cross-group peer.
/// While alive, companion RPCs (e.g. clipboard / virtual app list) and monitor switches within
/// [`CONTROL_ONCE_STREAM_GRACE`] after stream close remain authorized without a duplicate popup.
pub struct ControlStreamLeaseGuard {
    consent: Arc<ControlConsentManager>,
    node_id: String,
    revocation_gen: u64,
}

impl Drop for ControlStreamLeaseGuard {
    fn drop(&mut self) {
        let mut st = self
            .consent
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        // If this peer was explicitly revoked while the stream was still shutting down,
        // never resurrect a grace window after revocation!
        if st.revocation_gen.get(&self.node_id).copied().unwrap_or(0) != self.revocation_gen {
            return;
        }
        let rem = st
            .active_once_streams
            .entry(self.node_id.clone())
            .and_modify(|c| *c = c.saturating_sub(1))
            .or_insert(0);
        if *rem == 0 {
            st.active_once_streams.remove(&self.node_id);
            st.once_grace_until.insert(
                self.node_id.clone(),
                Instant::now() + CONTROL_ONCE_STREAM_GRACE,
            );
        }
    }
}

pub enum ControlConsentCheck {
    /// Immediately authorized (same mesh zero-auth, or already session/permanently trusted,
    /// or covered by an active `allow_once` stream lease).
    Immediate(Option<ControlStreamLeaseGuard>),
    /// Cross-group peer requires interactive user confirmation on this host.
    Pending(PendingControlApprovalWaiter),
    /// Fail-closed rejection (e.g. headless runtime without interactive approval support).
    Denied(ControlConsentError),
}

type InFlightConsentOutcome = Result<ApprovalDecision, ControlConsentError>;

struct InFlightControlApproval {
    approval_id: String,
    result_rx: watch::Receiver<Option<InFlightConsentOutcome>>,
    waiter_count: Arc<AtomicUsize>,
    cancel_tx: watch::Sender<bool>,
}

pub struct PendingControlApprovalWaiter {
    consent: Arc<ControlConsentManager>,
    node_id: String,
    approval_id: String,
    is_stream: bool,
    result_rx: watch::Receiver<Option<InFlightConsentOutcome>>,
    waiter_count: Arc<AtomicUsize>,
    cancel_tx: watch::Sender<bool>,
    completed: bool,
}

impl PendingControlApprovalWaiter {
    pub fn approval_id(&self) -> &str {
        &self.approval_id
    }

    pub async fn wait(mut self) -> Result<Option<ControlStreamLeaseGuard>, ControlConsentError> {
        let outcome = loop {
            if let Some(res) = self.result_rx.borrow().clone() {
                break res;
            }
            if self.result_rx.changed().await.is_err() {
                break Err(ControlConsentError::Denied(None));
            }
        };
        self.completed = true;
        match outcome {
            Ok(ApprovalDecision::AllowOnce) => {
                if self.is_stream {
                    Ok(Some(self.consent.acquire_once_stream_lease(&self.node_id)))
                } else {
                    Ok(None)
                }
            }
            Ok(ApprovalDecision::AllowSession | ApprovalDecision::AllowProject) => Ok(None),
            Ok(ApprovalDecision::Deny { reason }) | Ok(ApprovalDecision::Downgrade { reason }) => {
                Err(ControlConsentError::Denied(reason))
            }
            Err(err) => Err(err),
        }
    }
}

impl Drop for PendingControlApprovalWaiter {
    fn drop(&mut self) {
        let prev = self.waiter_count.fetch_sub(1, Ordering::AcqRel);
        if prev <= 1 && !self.completed {
            // Every requesting stream/RPC disconnected before host clicked Confirm/Deny:
            // cancel the pending approval immediately so the host popup auto-dismisses.
            let _ = self.cancel_tx.send(true);
        }
    }
}

#[derive(Default)]
pub(super) struct ControlConsentState {
    trusted_peers: HashMap<String, TrustedControlPeer>,
    pub(super) session_allowed: HashSet<String>,
    active_once_streams: HashMap<String, usize>,
    once_grace_until: HashMap<String, Instant>,
    revocation_gen: HashMap<String, u64>,
    in_flight: HashMap<String, InFlightControlApproval>,
}

/// Manages same-mesh zero-auth vs cross-group click-to-confirm authorization on the controlled host.
pub struct ControlConsentManager {
    store: ConfigStore,
    runtime_slot: RwLock<Option<Runtime>>,
    pub(super) state: StdMutex<ControlConsentState>,
}

impl ControlConsentManager {
    pub fn new(store: ConfigStore) -> Self {
        let persisted = store
            .load_internal_json::<Vec<TrustedControlPeer>>(INTERNAL_CONTROL_TRUSTED_PEERS_KEY)
            .ok()
            .flatten()
            .unwrap_or_default();
        let mut trusted_peers = HashMap::new();
        for peer in persisted {
            if !peer.node_id.trim().is_empty() {
                trusted_peers.insert(peer.node_id.clone(), peer);
            }
        }
        Self {
            store,
            runtime_slot: RwLock::new(None),
            state: StdMutex::new(ControlConsentState {
                trusted_peers,
                ..Default::default()
            }),
        }
    }

    pub fn attach_runtime(&self, runtime: Runtime) {
        *self.runtime_slot.write().unwrap_or_else(|e| e.into_inner()) = Some(runtime);
    }

    fn save_trusted_peers_list(&self, list: &[TrustedControlPeer]) {
        let owned = list.to_vec();
        let _ = self.store.save_internal_json(
            INTERNAL_CONTROL_TRUSTED_PEERS_KEY,
            "Trusted cross-group remote control peers",
            &owned,
        );
    }

    pub fn list_trusted_peers(&self) -> Vec<TrustedControlPeer> {
        let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let mut out: Vec<TrustedControlPeer> = st.trusted_peers.values().cloned().collect();
        out.sort_by(|a, b| b.trusted_at.cmp(&a.trusted_at));
        out
    }

    pub fn list_session_allowed_node_ids(&self) -> Vec<String> {
        let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let mut out: Vec<String> = st.session_allowed.iter().cloned().collect();
        out.sort();
        out
    }

    pub fn revoke_peer(&self, node_id: &str) -> bool {
        let clean = node_id.trim();
        let (removed, snapshot) = {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let gen_entry = st.revocation_gen.entry(clean.to_owned()).or_insert(0);
            *gen_entry = gen_entry.wrapping_add(1);
            let r1 = st.trusted_peers.remove(clean).is_some();
            let r2 = st.session_allowed.remove(clean);
            let r3 = st.once_grace_until.remove(clean).is_some();
            let r4 = st.active_once_streams.remove(clean).is_some();
            if let Some(inflight) = st.in_flight.remove(clean) {
                let _ = inflight.cancel_tx.send(true);
            }
            let list: Vec<TrustedControlPeer> = st.trusted_peers.values().cloned().collect();
            (r1 || r2 || r3 || r4, list)
        };
        if removed {
            self.save_trusted_peers_list(&snapshot);
        }
        removed
    }

    /// Clears all in-memory session-scoped control consents and cancels any in-flight prompts.
    /// Called on Hub logout so a re-login starts with a clean consent slate.
    pub fn clear_session_state(&self) {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let affected: Vec<String> = st
            .session_allowed
            .iter()
            .chain(st.active_once_streams.keys())
            .chain(st.once_grace_until.keys())
            .cloned()
            .collect();
        for peer in affected {
            let gen_entry = st.revocation_gen.entry(peer).or_insert(0);
            *gen_entry = gen_entry.wrapping_add(1);
        }
        st.session_allowed.clear();
        st.active_once_streams.clear();
        st.once_grace_until.clear();
        for (_, inflight) in st.in_flight.drain() {
            let _ = inflight.cancel_tx.send(true);
        }
    }

    fn acquire_once_stream_lease(self: &Arc<Self>, node_id: &str) -> ControlStreamLeaseGuard {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let revocation_gen = st.revocation_gen.get(node_id).copied().unwrap_or(0);
        *st.active_once_streams
            .entry(node_id.to_owned())
            .or_insert(0) += 1;
        st.once_grace_until.remove(node_id);
        ControlStreamLeaseGuard {
            consent: Arc::clone(self),
            node_id: node_id.to_owned(),
            revocation_gen,
        }
    }

    /// Evaluates whether an incoming peer may immediately control this host (same-mesh zero-auth
    /// or previously confirmed) or must pause for interactive click-to-confirm approval.
    pub fn check_or_request(
        self: &Arc<Self>,
        peer_auth: &PeerAuthInfo,
        peer_name: &str,
        relation_label: &str,
        request_desc: &str,
        is_stream: bool,
    ) -> ControlConsentCheck {
        // Same-mesh (same owner account / SameOwner trust ring) -> ZERO authorization required!
        if peer_auth.is_zero_auth_control() {
            return ControlConsentCheck::Immediate(None);
        }

        let node_id = peer_auth.remote_node_id.trim().to_owned();
        if node_id.is_empty() {
            return ControlConsentCheck::Denied(ControlConsentError::Denied(Some(
                "未知远端节点身份".to_owned(),
            )));
        }

        let now = Instant::now();
        {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if st.trusted_peers.contains_key(&node_id) || st.session_allowed.contains(&node_id) {
                return ControlConsentCheck::Immediate(None);
            }
            let active_cnt = st.active_once_streams.get(&node_id).copied().unwrap_or(0);
            let within_grace = st
                .once_grace_until
                .get(&node_id)
                .is_some_and(|deadline| *deadline > now);
            if active_cnt > 0 || within_grace {
                if is_stream {
                    let revocation_gen = st.revocation_gen.get(&node_id).copied().unwrap_or(0);
                    *st.active_once_streams.entry(node_id.clone()).or_insert(0) += 1;
                    st.once_grace_until.remove(&node_id);
                    return ControlConsentCheck::Immediate(Some(ControlStreamLeaseGuard {
                        consent: Arc::clone(self),
                        node_id,
                        revocation_gen,
                    }));
                }
                return ControlConsentCheck::Immediate(None);
            }

            // Coalesce concurrent requests from the same peer into a single approval dialog.
            if let Some(existing) = st.in_flight.get(&node_id) {
                existing.waiter_count.fetch_add(1, Ordering::AcqRel);
                return ControlConsentCheck::Pending(PendingControlApprovalWaiter {
                    consent: Arc::clone(self),
                    node_id,
                    approval_id: existing.approval_id.clone(),
                    is_stream,
                    result_rx: existing.result_rx.clone(),
                    waiter_count: Arc::clone(&existing.waiter_count),
                    cancel_tx: existing.cancel_tx.clone(),
                    completed: false,
                });
            }

            // First waiter for this cross-group peer: fail-closed if no interactive Runtime attached.
            let runtime = self
                .runtime_slot
                .read()
                .unwrap_or_else(|e| e.into_inner())
                .clone();
            let Some(runtime) = runtime else {
                return ControlConsentCheck::Denied(ControlConsentError::Unavailable(
                    "对方设备当前未开启交互式授权确认，已拒绝跨组远程控制".to_owned(),
                ));
            };

            let short_id: String = node_id.chars().take(12).collect();
            let display_peer = if peer_name.trim().is_empty() {
                short_id.clone()
            } else {
                peer_name.trim().to_owned()
            };
            let req = ApprovalRequest {
                id: String::new(),
                agent_id: "remote-control".to_owned(),
                session_id: format!("cross-group:{short_id}"),
                tool_name: "remote.control".to_owned(),
                risk: RiskLevel::High,
                reason: format!(
                    "设备「{display_peer}」属于外部组网（{relation_label}），与本机不在同一组网内，需要你点击确认授权后才允许访问画面或操控输入。"
                ),
                summary: format!("跨组设备「{display_peer}」请求{request_desc}"),
                approval_key: format!("remote_control:{short_id}"),
                created_at: chrono::Utc::now(),
                source: Some("mesh_control".to_owned()),
                category: Some("remote_control".to_owned()),
                title: Some(format!("跨组远程控制请求 · {display_peer}")),
                flow: None,
                stage_index: None,
                stage_total: None,
                stage_label: None,
                details: Some(json!({
                    "请求设备": display_peer,
                    "节点 ID": short_id,
                    "组网关系": relation_label,
                    "请求内容": request_desc,
                })),
                allowed_decisions: vec![
                    "allow_once".to_owned(),
                    "allow_session".to_owned(),
                    "allow_project".to_owned(),
                    "deny".to_owned(),
                ],
                downgrade_label: None,
            };

            let (registered, decision_rx) = runtime.register_external_approval(req);
            let approval_id = registered.id.clone();
            let (result_tx, result_rx) = watch::channel::<Option<InFlightConsentOutcome>>(None);
            let (cancel_tx, mut cancel_rx) = watch::channel(false);
            let waiter_count = Arc::new(AtomicUsize::new(1));

            st.in_flight.insert(
                node_id.clone(),
                InFlightControlApproval {
                    approval_id: approval_id.clone(),
                    result_rx: result_rx.clone(),
                    waiter_count: Arc::clone(&waiter_count),
                    cancel_tx: cancel_tx.clone(),
                },
            );

            let consent_bg = Arc::clone(self);
            let node_bg = node_id.clone();
            let account_bg = peer_auth.account_id.clone();
            let name_bg = display_peer;
            let approval_id_bg = approval_id.clone();
            tokio::spawn(async move {
                let outcome: InFlightConsentOutcome = match runtime
                    .wait_external_approval(
                        &registered,
                        decision_rx,
                        &mut cancel_rx,
                        CONTROL_APPROVAL_TIMEOUT,
                    )
                    .await
                {
                    Ok(dec) => Ok(dec),
                    Err(err) => {
                        if err.contains("timed out") {
                            Err(ControlConsentError::TimedOut)
                        } else {
                            Err(ControlConsentError::Denied(None))
                        }
                    }
                };

                let mut to_persist: Option<Vec<TrustedControlPeer>> = None;
                {
                    let mut st_bg = consent_bg.state.lock().unwrap_or_else(|e| e.into_inner());
                    if st_bg
                        .in_flight
                        .get(&node_bg)
                        .is_some_and(|e| e.approval_id == approval_id_bg)
                    {
                        st_bg.in_flight.remove(&node_bg);
                    }
                    match &outcome {
                        Ok(ApprovalDecision::AllowSession) => {
                            st_bg.session_allowed.insert(node_bg.clone());
                        }
                        Ok(ApprovalDecision::AllowProject) => {
                            st_bg.session_allowed.insert(node_bg.clone());
                            st_bg.trusted_peers.insert(
                                node_bg.clone(),
                                TrustedControlPeer {
                                    node_id: node_bg.clone(),
                                    name: name_bg,
                                    account_id: account_bg,
                                    trusted_at: chrono::Utc::now().to_rfc3339(),
                                },
                            );
                            to_persist = Some(st_bg.trusted_peers.values().cloned().collect());
                        }
                        _ => {}
                    }
                }
                if let Some(list) = to_persist {
                    consent_bg.save_trusted_peers_list(&list);
                }
                let _ = result_tx.send(Some(outcome));
            });

            ControlConsentCheck::Pending(PendingControlApprovalWaiter {
                consent: Arc::clone(self),
                node_id,
                approval_id,
                is_stream,
                result_rx,
                waiter_count,
                cancel_tx,
                completed: false,
            })
        }
    }
}

/// View of an outbound standalone invite-code remote control session (in-memory only;
/// NEVER persisted to Mesh nodes or savedHosts).
#[derive(Clone, Debug, Serialize)]
pub struct OutboundControlSessionView {
    pub session_id: String,
    pub host_node_id: String,
    pub host_name: String,
    pub host_os: String,
    pub host_arch: String,
    pub invite_kind: ControlInviteKind,
    pub created_at: String,
}

#[derive(Clone, Debug)]
struct OutboundControlSession {
    session_id: String,
    host_node_id: String,
    host_name: String,
    host_os: String,
    host_arch: String,
    host_addr: NodeAddrResponse,
    invite_kind: ControlInviteKind,
    ticket: SignedControlTicket,
    created_at: String,
}

impl OutboundControlSession {
    fn to_view(&self) -> OutboundControlSessionView {
        OutboundControlSessionView {
            session_id: self.session_id.clone(),
            host_node_id: self.host_node_id.clone(),
            host_name: self.host_name.clone(),
            host_os: self.host_os.clone(),
            host_arch: self.host_arch.clone(),
            invite_kind: self.invite_kind,
            created_at: self.created_at.clone(),
        }
    }
}

struct InboundControlSessionEntry {
    session_id: String,
    controller_node_id: String,
    controller_name: String,
    invite_kind: ControlInviteKind,
    invite_version: i64,
    connected_at: String,
    expires_at_unix: i64,
    cancel_tx: watch::Sender<bool>,
    active_streams: usize,
}

#[derive(Clone, Debug, Serialize)]
pub struct InboundControlSessionView {
    pub session_id: String,
    pub controller_node_id: String,
    pub controller_name: String,
    pub invite_kind: ControlInviteKind,
    pub invite_version: i64,
    pub connected_at: String,
    pub active_streams: usize,
}

struct StandaloneControlInner {
    min_permanent_version: i64,
    permanent_enabled: bool,
    revoked_sessions: HashSet<String>,
    inbound_sessions: HashMap<String, InboundControlSessionEntry>,
    outbound_sessions: HashMap<String, OutboundControlSession>,
    #[cfg(feature = "desktop-control")]
    webrtc_sessions: HashMap<String, astmora_control::webrtc_host::WebRtcSessionHandle>,
}

impl Default for StandaloneControlInner {
    fn default() -> Self {
        Self {
            min_permanent_version: 0,
            permanent_enabled: true,
            revoked_sessions: HashSet::new(),
            inbound_sessions: HashMap::new(),
            outbound_sessions: HashMap::new(),
            #[cfg(feature = "desktop-control")]
            webrtc_sessions: HashMap::new(),
        }
    }
}

pub struct InboundControlStreamGuard {
    registry: Arc<StandaloneControlRegistry>,
    session_id: String,
}

impl Drop for InboundControlStreamGuard {
    fn drop(&mut self) {
        let mut st = self
            .registry
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if let Some(entry) = st.inbound_sessions.get_mut(&self.session_id) {
            entry.active_streams = entry.active_streams.saturating_sub(1);
        }
    }
}

/// Thread-safe runtime state for standalone invite-code remote control (both Host A inbound
/// ticket validation/revocation and Controller B in-memory outbound sessions).
pub struct StandaloneControlRegistry {
    self_node_id: String,
    pub(super) hub_signing_key: RwLock<Option<EndpointId>>,
    state: StdMutex<StandaloneControlInner>,
    events_tx: broadcast::Sender<Value>,
}

impl StandaloneControlRegistry {
    pub fn new(self_node_id: String) -> Self {
        let (events_tx, _) = broadcast::channel(128);
        Self {
            self_node_id,
            hub_signing_key: RwLock::new(None),
            state: StdMutex::new(StandaloneControlInner::default()),
            events_tx,
        }
    }

    pub fn set_hub_signing_key(&self, key: Option<EndpointId>) {
        *self
            .hub_signing_key
            .write()
            .unwrap_or_else(|e| e.into_inner()) = key;
    }

    /// Clears Hub signing key, cancels and removes all inbound/outbound standalone control sessions,
    /// and resets permanent policy state on Hub logout.
    pub fn clear_all(&self) {
        self.set_hub_signing_key(None);
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        for (_, entry) in st.inbound_sessions.drain() {
            let _ = entry.cancel_tx.send(true);
        }
        st.outbound_sessions.clear();
        st.revoked_sessions.clear();
        #[cfg(feature = "desktop-control")]
        st.webrtc_sessions.clear();
        st.min_permanent_version = 0;
        st.permanent_enabled = true;
    }

    pub fn subscribe_events(&self) -> broadcast::Receiver<Value> {
        self.events_tx.subscribe()
    }

    pub fn emit_event(&self, event: Value) {
        let _ = self.events_tx.send(event);
    }

    pub fn sync_permanent_policy(&self, version: i64, enabled: bool) -> Vec<String> {
        let mut kicked_peers = Vec::new();
        let mut revoked_ids = Vec::new();
        {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if version > st.min_permanent_version {
                st.min_permanent_version = version;
            }
            st.permanent_enabled = enabled;
            let min_ver = st.min_permanent_version;
            let perm_enabled = st.permanent_enabled;
            st.inbound_sessions.retain(|sid, entry| {
                let invalidate = entry.invite_kind == ControlInviteKind::Permanent
                    && (!perm_enabled || entry.invite_version < min_ver);
                if invalidate {
                    let _ = entry.cancel_tx.send(true);
                    kicked_peers.push(entry.controller_node_id.clone());
                    revoked_ids.push(sid.clone());
                    false
                } else {
                    true
                }
            });
            for sid in &revoked_ids {
                st.revoked_sessions.insert(sid.clone());
            }
        }
        for sid in revoked_ids {
            self.emit_event(json!({
                "type": "control_session_revoked",
                "session_id": sid,
                "reason": if enabled { "permanent_invite_refreshed" } else { "permanent_invite_disabled" },
            }));
        }
        kicked_peers
    }

    pub fn revoke_session(&self, session_id: &str, reason: &str) -> Option<String> {
        let clean = session_id.trim();
        let mut kicked_peer = None;
        {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if st.revoked_sessions.len() > 4096 {
                st.revoked_sessions.clear();
            }
            st.revoked_sessions.insert(clean.to_owned());
            if let Some(entry) = st.inbound_sessions.remove(clean) {
                let _ = entry.cancel_tx.send(true);
                kicked_peer = Some(entry.controller_node_id);
            }
            st.outbound_sessions.remove(clean);
        }
        self.emit_event(json!({
            "type": "control_session_revoked",
            "session_id": clean,
            "reason": reason,
        }));
        kicked_peer
    }

    fn register_outbound(&self, session: OutboundControlSession) -> OutboundControlSessionView {
        let view = session.to_view();
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        st.outbound_sessions.insert(session.session_id.clone(), session);
        view
    }

    fn get_outbound(&self, session_id: &str) -> Option<OutboundControlSession> {
        let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        st.outbound_sessions.get(session_id.trim()).cloned()
    }

    pub fn list_outbound(&self) -> Vec<OutboundControlSessionView> {
        let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let mut list: Vec<OutboundControlSessionView> =
            st.outbound_sessions.values().map(|s| s.to_view()).collect();
        list.sort_by(|a, b| b.created_at.cmp(&a.created_at));
        list
    }

    pub fn list_inbound(&self) -> Vec<InboundControlSessionView> {
        let now = chrono::Utc::now().timestamp();
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        st.inbound_sessions.retain(|_, e| e.expires_at_unix > now);
        let mut list: Vec<InboundControlSessionView> = st
            .inbound_sessions
            .values()
            .map(|e| InboundControlSessionView {
                session_id: e.session_id.clone(),
                controller_node_id: e.controller_node_id.clone(),
                controller_name: e.controller_name.clone(),
                invite_kind: e.invite_kind,
                invite_version: e.invite_version,
                connected_at: e.connected_at.clone(),
                active_streams: e.active_streams,
            })
            .collect();
        list.sort_by(|a, b| b.connected_at.cmp(&a.connected_at));
        list
    }

    pub fn verify_and_enter_inbound(
        self: &Arc<Self>,
        peer_auth: &PeerAuthInfo,
        auth_payload: &[u8],
    ) -> Result<(InboundControlStreamGuard, watch::Receiver<bool>), (&'static str, String)> {
        let ticket: SignedControlTicket = serde_json::from_slice(auth_payload)
            .map_err(|_| ("invalid_ticket", "远控票据格式无效".to_owned()))?;
        let hub_key = self
            .hub_signing_key
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .ok_or_else(|| ("hub_key_missing", "本机未获取 Hub 签名公钥，无法校验远控票据".to_owned()))?;
        verify_control_ticket(&hub_key, &ticket)
            .map_err(|_| ("invalid_signature", "远控票据签名校验失败".to_owned()))?;

        let p = &ticket.payload;
        if p.host_node_id != self.self_node_id {
            return Err(("wrong_host", "远控票据目标主机不匹配".to_owned()));
        }
        if p.controller_node_id != peer_auth.remote_node_id {
            return Err(("wrong_controller", "远控票据控制端身份与当前连接不匹配".to_owned()));
        }

        let now = chrono::Utc::now().timestamp();
        let mut newly_connected: Option<Value> = None;
        let cancel_rx = {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if st.revoked_sessions.contains(&p.session_id) {
                return Err(("session_revoked", "该远控会话已断开或已失效".to_owned()));
            }
            if p.invite_kind == ControlInviteKind::Permanent {
                if !st.permanent_enabled {
                    return Err(("invite_disabled", "主机已停用永久远控邀请码".to_owned()));
                }
                if p.invite_version < st.min_permanent_version {
                    return Err(("invite_refreshed", "主机已手动刷新永久远控邀请码，请使用新邀请码重连".to_owned()));
                }
            }

            if let Some(entry) = st.inbound_sessions.get_mut(&p.session_id) {
                if now > entry.expires_at_unix {
                    let _ = entry.cancel_tx.send(true);
                    st.inbound_sessions.remove(&p.session_id);
                    return Err(("session_expired", "远控会话已过期，请重新输入邀请码".to_owned()));
                }
                entry.active_streams += 1;
                entry.cancel_tx.subscribe()
            } else {
                if now > p.expires_at {
                    return Err(("ticket_expired", "远控票据已过期，请重新输入邀请码".to_owned()));
                }
                let (cancel_tx, cancel_rx) = watch::channel(false);
                let connected_at = chrono::Utc::now().to_rfc3339();
                st.inbound_sessions.insert(
                    p.session_id.clone(),
                    InboundControlSessionEntry {
                        session_id: p.session_id.clone(),
                        controller_node_id: p.controller_node_id.clone(),
                        controller_name: p.controller_name.clone(),
                        invite_kind: p.invite_kind,
                        invite_version: p.invite_version,
                        connected_at: connected_at.clone(),
                        expires_at_unix: now + 12 * 3600,
                        cancel_tx,
                        active_streams: 1,
                    },
                );
                newly_connected = Some(json!({
                    "type": "control_session_connected",
                    "session_id": p.session_id,
                    "controller_node_id": p.controller_node_id,
                    "controller_name": p.controller_name,
                    "invite_kind": p.invite_kind.as_str(),
                    "invite_version": p.invite_version,
                    "connected_at": connected_at,
                }));
                cancel_rx
            }
        };

        if let Some(ev) = newly_connected {
            self.emit_event(ev);
        }

        Ok((
            InboundControlStreamGuard {
                registry: Arc::clone(self),
                session_id: p.session_id.clone(),
            },
            cancel_rx,
        ))
    }

    /// Verifies a Hub-signed `SignedControlTicket` for an incoming WebRTC P2P browser offer and
    /// registers the session in `inbound_sessions` so the host UI tracks it and can kick it live.
    #[cfg(feature = "desktop-control")]
    pub fn verify_webrtc_ticket(
        self: &Arc<Self>,
        ticket: &SignedControlTicket,
    ) -> Result<(InboundControlStreamGuard, watch::Receiver<bool>), (&'static str, String)> {
        let hub_key = self
            .hub_signing_key
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .ok_or_else(|| ("hub_key_missing", "本机未获取 Hub 签名公钥，无法校验远控票据".to_owned()))?;
        verify_control_ticket(&hub_key, ticket)
            .map_err(|_| ("invalid_signature", "远控票据签名校验失败".to_owned()))?;

        let p = &ticket.payload;
        if p.host_node_id != self.self_node_id {
            return Err(("wrong_host", "远控票据目标主机不匹配".to_owned()));
        }

        let now = chrono::Utc::now().timestamp();
        let mut newly_connected: Option<Value> = None;
        let cancel_rx = {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if st.revoked_sessions.contains(&p.session_id) {
                return Err(("session_revoked", "该远控会话已断开或已失效".to_owned()));
            }
            if p.invite_kind == ControlInviteKind::Permanent {
                if !st.permanent_enabled {
                    return Err(("invite_disabled", "主机已停用永久远控邀请码".to_owned()));
                }
                if p.invite_version < st.min_permanent_version {
                    return Err((
                        "invite_refreshed",
                        "主机已手动刷新永久远控邀请码，请使用新邀请码重连".to_owned(),
                    ));
                }
            }

            if let Some(entry) = st.inbound_sessions.get_mut(&p.session_id) {
                if now > entry.expires_at_unix {
                    let _ = entry.cancel_tx.send(true);
                    st.inbound_sessions.remove(&p.session_id);
                    return Err(("session_expired", "远控会话已过期，请重新输入邀请码".to_owned()));
                }
                entry.active_streams += 1;
                entry.cancel_tx.subscribe()
            } else {
                if now > p.expires_at {
                    return Err(("ticket_expired", "远控票据已过期，请重新输入邀请码".to_owned()));
                }
                let (cancel_tx, cancel_rx) = watch::channel(false);
                let connected_at = chrono::Utc::now().to_rfc3339();
                st.inbound_sessions.insert(
                    p.session_id.clone(),
                    InboundControlSessionEntry {
                        session_id: p.session_id.clone(),
                        controller_node_id: p.controller_node_id.clone(),
                        controller_name: p.controller_name.clone(),
                        invite_kind: p.invite_kind,
                        invite_version: p.invite_version,
                        connected_at: connected_at.clone(),
                        expires_at_unix: now + 12 * 3600,
                        cancel_tx,
                        active_streams: 1,
                    },
                );
                newly_connected = Some(json!({
                    "type": "control_session_connected",
                    "session_id": p.session_id,
                    "controller_node_id": p.controller_node_id,
                    "controller_name": p.controller_name,
                    "invite_kind": p.invite_kind.as_str(),
                    "invite_version": p.invite_version,
                    "connected_at": connected_at,
                }));
                cancel_rx
            }
        };

        if let Some(ev) = newly_connected {
            self.emit_event(ev);
        }

        Ok((
            InboundControlStreamGuard {
                registry: Arc::clone(self),
                session_id: p.session_id.clone(),
            },
            cancel_rx,
        ))
    }

    #[cfg(feature = "desktop-control")]
    pub fn insert_webrtc_handle(
        &self,
        signal_id: String,
        handle: astmora_control::webrtc_host::WebRtcSessionHandle,
    ) {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        st.webrtc_sessions.insert(signal_id, handle);
    }

    #[cfg(feature = "desktop-control")]
    pub fn get_webrtc_handle(
        &self,
        signal_id: &str,
    ) -> Option<astmora_control::webrtc_host::WebRtcSessionHandle> {
        let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        st.webrtc_sessions.get(signal_id).cloned()
    }

    #[cfg(feature = "desktop-control")]
    pub fn remove_webrtc_handle(
        &self,
        signal_id: &str,
    ) -> Option<astmora_control::webrtc_host::WebRtcSessionHandle> {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        st.webrtc_sessions.remove(signal_id)
    }
}


impl MeshManager {
    pub fn attach_runtime(&self, runtime: Runtime) {
        self.control_consent.attach_runtime(runtime);
    }

    pub fn control_consent(&self) -> &Arc<ControlConsentManager> {
        &self.control_consent
    }

    pub fn list_trusted_control_peers(&self) -> Vec<TrustedControlPeer> {
        self.control_consent.list_trusted_peers()
    }

    pub fn list_session_control_peers(&self) -> Vec<String> {
        self.control_consent.list_session_allowed_node_ids()
    }

    pub async fn revoke_trusted_control_peer(&self, node_id: &str) -> bool {
        let removed = self.control_consent.revoke_peer(node_id);
        if let Ok(peer) = node_id.trim().parse::<EndpointId>() {
            let slot = self.node.read().await;
            if let Some(node) = slot.as_ref() {
                node.disconnect_peer(peer);
            }
        }
        removed
    }

    pub fn resolve_peer_display_info(&self, remote_node_id: &str) -> (String, &'static str) {
        if let Ok(cache) = self.peer_cache.read() {
            if let Some(node) = cache.nodes.iter().find(|n| n.node_id == remote_node_id) {
                let rel = match node.relation {
                    PeerRelation::SelfAccount | PeerRelation::MeshGroup => "同组网设备",
                    PeerRelation::GroupPeer => "跨组协作成员",
                    PeerRelation::PeerGrant => "跨组授权设备",
                };
                return (node.name.clone(), rel);
            }
        }
        (String::new(), "外部组网设备")
    }

    pub fn peer_requires_control_approval(&self, raw_node_id: &str) -> bool {
        if self.is_local_control_target(raw_node_id) {
            return false;
        }
        let clean = parse_mesh_node_id(raw_node_id).unwrap_or(raw_node_id.trim());
        self.cached_node(clean).is_some_and(|n| {
            !matches!(n.relation, PeerRelation::SelfAccount | PeerRelation::MeshGroup)
        })
    }


    pub fn cached_remote_control_nodes(&self) -> Vec<NodeSummary> {
        let Ok(cache) = self.peer_cache.read() else {
            return Vec::new();
        };
        cache
            .nodes
            .iter()
            .filter(|n| {
                n.node_id != cache.self_node_id
                    && (matches!(n.relation, PeerRelation::SelfAccount | PeerRelation::MeshGroup)
                        || n.scopes.iter().any(|s| {
                            s == SCOPE_CONTROL
                                || s == SCOPE_GROUP
                                || s == SCOPE_WORKBENCH
                                || s == SCOPE_XFER
                        }))
            })
            .cloned()
            .collect()
    }

    pub async fn control_nodes(&self, refresh: bool) -> Vec<NodeSummary> {
        let cache_empty = self
            .peer_cache
            .read()
            .map(|c| c.nodes.is_empty())
            .unwrap_or(true);
        if (refresh || cache_empty) && self.has_node().await {
            let _ = self.list_nodes().await;
        }
        self.cached_remote_control_nodes()
    }

    pub fn is_local_control_target(&self, raw_id: &str) -> bool {
        let clean = parse_mesh_node_id(raw_id).unwrap_or(raw_id.trim());
        if clean.is_empty()
            || clean.eq_ignore_ascii_case("local")
            || clean.eq_ignore_ascii_case("self")
        {
            return true;
        }
        let self_id = self.self_node_id_cached();
        !self_id.is_empty() && clean.eq_ignore_ascii_case(&self_id)
    }

    /// Invokes a native `astmora-control` RPC action either locally or over `/astmora/control/1`
    /// QUIC P2P stream to a remote authorized peer.
    pub async fn invoke_control_rpc(
        &self,
        raw_node_id: &str,
        req: astmora_control::ControlRpcRequest,
        timeout: Duration,
    ) -> Result<astmora_control::ControlRpcResponse, String> {
        if self.is_local_control_target(raw_node_id) {
            return Ok(
                match astmora_control::execute_local_action(&req.action, &req.params, req.ai).await
                {
                    Ok(result) => astmora_control::ControlRpcResponse::ok(result),
                    Err(err) => astmora_control::ControlRpcResponse::err(err),
                },
            );
        }
        let clean = parse_mesh_node_id(raw_node_id).unwrap_or(raw_node_id.trim());
        let peer: EndpointId = clean
            .parse()
            .map_err(|_| format!("无效的 Mesh 节点 ID：{clean}"))?;

        let mut last_err = String::new();
        for attempt in 0..2 {
            let node = self
                .active_node()
                .await
                .ok_or_else(|| "Mesh 尚未连接，无法控制远端节点".to_owned())?;
            let (send, recv) = match node.open_control_stream(peer).await {
                Ok(pair) => pair,
                Err(err) => {
                    last_err = format!("连接远端控制通道失败：{err}");
                    if attempt == 0 {
                        continue;
                    }
                    return Err(last_err);
                }
            };
            match tokio::time::timeout(
                timeout,
                astmora_control::invoke_control_rpc(send, recv, &req),
            )
            .await
            {
                Ok(Ok(resp)) => return Ok(resp),
                Ok(Err(err)) => {
                    last_err = format!("远端控制 RPC 失败：{err}");
                    if attempt == 0 {
                        continue;
                    }
                    return Err(last_err);
                }
                Err(_) => return Err("远端控制 RPC 超时".to_owned()),
            }
        }
        Err(last_err)
    }

    /// Opens a full-duplex live H.264/JPEG + input control stream over `/astmora/control/1`.
    pub async fn open_control_stream(
        &self,
        raw_node_id: &str,
        start: astmora_control::ControlStreamStart,
    ) -> Result<astmora_control::RemoteControlStream<SendStream, RecvStream>, String> {
        let (stream, _) = self.open_control_stream_with_conn(raw_node_id, start).await?;
        Ok(stream)
    }

    /// Opens a live control stream over `/astmora/control/1` and returns the underlying QUIC
    /// `Connection` for live Direct/Relay path and RTT monitoring.
    pub async fn open_control_stream_with_conn(
        &self,
        raw_node_id: &str,
        start: astmora_control::ControlStreamStart,
    ) -> Result<
        (
            astmora_control::RemoteControlStream<SendStream, RecvStream>,
            Connection,
        ),
        String,
    > {
        let clean = parse_mesh_node_id(raw_node_id).unwrap_or(raw_node_id.trim());
        let peer: EndpointId = clean
            .parse()
            .map_err(|_| format!("无效的 Mesh 节点 ID：{clean}"))?;

        let mut last_err = String::new();
        for attempt in 0..2 {
            let node = self
                .active_node()
                .await
                .ok_or_else(|| "Mesh 尚未连接，无法打开远端屏幕流".to_owned())?;
            let (send, recv, conn) = match node.open_control_stream_with_conn(peer).await {
                Ok(triple) => triple,
                Err(err) => {
                    last_err = format!("连接远端控制流失败：{err}");
                    if attempt == 0 {
                        continue;
                    }
                    return Err(last_err);
                }
            };
            match tokio::time::timeout(
                Duration::from_secs(12),
                astmora_control::open_remote_control_stream(send, recv, &start),
            )
            .await
            {
                Ok(Ok(stream)) => return Ok((stream, conn)),
                Ok(Err(err)) => {
                    last_err = format!("初始化远端屏幕流失败：{err}");
                    if attempt == 0 {
                        continue;
                    }
                    return Err(last_err);
                }
                Err(_) => return Err("初始化远端屏幕流超时".to_owned()),
            }
        }
        Err(last_err)
    }


    // ========================================================================
    // Standalone Remote Control (Dual Invite Codes + Zero Mesh Discovery)
    // ========================================================================

    pub fn subscribe_control_events(&self) -> broadcast::Receiver<Value> {
        self.standalone_control.subscribe_events()
    }

    pub async fn get_control_invites(&self) -> Result<ControlInvitesResponse, String> {
        let hub = self.active_hub_client().await?;
        let mut resp = hub
            .get_control_invites()
            .await
            .map_err(|e| format!("获取远控邀请码失败：{e}"))?;
        let sk = self.local_secret_key().await;
        if let Some(ref mut ot) = resp.one_time {
            Self::unseal_control_invite_with_key(&sk, ot);
        }
        if let Some(ref mut perm) = resp.permanent {
            Self::unseal_control_invite_with_key(&sk, perm);
            let kicked = self
                .standalone_control
                .sync_permanent_policy(perm.version, perm.enabled);
            self.disconnect_ticket_peers(&kicked).await;
        }
        Ok(resp)
    }

    pub async fn refresh_control_invite(
        &self,
        kind: ControlInviteKind,
    ) -> Result<ControlInviteView, String> {
        let hub = self.active_hub_client().await?;
        let mut inv = hub
            .refresh_control_invite(kind)
            .await
            .map_err(|e| format!("刷新远控邀请码失败：{e}"))?;
        let sk = self.local_secret_key().await;
        Self::unseal_control_invite_with_key(&sk, &mut inv);
        if inv.kind == ControlInviteKind::Permanent {
            let kicked = self
                .standalone_control
                .sync_permanent_policy(inv.version, inv.enabled);
            self.disconnect_ticket_peers(&kicked).await;
        }
        self.standalone_control.emit_event(json!({
            "type": "control_invite_rotated",
            "kind": inv.kind.as_str(),
            "version": inv.version,
            "reason": "manual_refresh",
            "invite": inv,
        }));
        Ok(inv)
    }

    pub async fn set_control_invite_enabled(
        &self,
        kind: ControlInviteKind,
        enabled: bool,
    ) -> Result<ControlInviteView, String> {
        let hub = self.active_hub_client().await?;
        let mut inv = hub
            .set_control_invite_enabled(kind, enabled)
            .await
            .map_err(|e| format!("更新远控邀请码状态失败：{e}"))?;
        let sk = self.local_secret_key().await;
        Self::unseal_control_invite_with_key(&sk, &mut inv);
        if inv.kind == ControlInviteKind::Permanent {
            let kicked = self
                .standalone_control
                .sync_permanent_policy(inv.version, inv.enabled);
            self.disconnect_ticket_peers(&kicked).await;
        }
        Ok(inv)
    }

    /// Redeems a standalone remote control invite code (`RC1-...` or `RCP-...`) and registers
    /// an ephemeral in-memory control session (NEVER persisted into Mesh nodes or savedHosts).
    pub async fn connect_control_by_code(
        &self,
        code: &str,
    ) -> Result<OutboundControlSessionView, String> {
        let hub = self.active_hub_client().await?;
        let redeemed = hub
            .redeem_control_invite(code)
            .await
            .map_err(|e| format!("连接远控邀请码失败：{e}"))?;
        let session = OutboundControlSession {
            session_id: redeemed.session_id,
            host_node_id: redeemed.host_node_id,
            host_name: redeemed.host_name,
            host_os: redeemed.host_os,
            host_arch: redeemed.host_arch,
            host_addr: redeemed.host_addr,
            invite_kind: redeemed.invite_kind,
            ticket: redeemed.ticket,
            created_at: chrono::Utc::now().to_rfc3339(),
        };
        Ok(self.standalone_control.register_outbound(session))
    }

    pub fn get_outbound_control_session_view(
        &self,
        session_id: &str,
    ) -> Option<OutboundControlSessionView> {
        self.standalone_control
            .get_outbound(session_id)
            .map(|s| s.to_view())
    }

    pub async fn list_control_sessions(
        &self,
    ) -> Result<(Vec<InboundControlSessionView>, Vec<OutboundControlSessionView>, Vec<ControlSessionView>), String>
    {
        let inbound = self.standalone_control.list_inbound();
        let outbound = self.standalone_control.list_outbound();
        let hub_sessions = match self.active_hub_client().await {
            Ok(hub) => hub
                .list_control_sessions()
                .await
                .map(|r| r.sessions)
                .unwrap_or_default(),
            Err(_) => Vec::new(),
        };
        Ok((inbound, outbound, hub_sessions))
    }

    pub async fn close_control_session(&self, session_id: &str) -> Result<(), String> {
        let clean = session_id.trim();
        if let Ok(hub) = self.active_hub_client().await {
            let _ = hub.revoke_control_session(clean).await;
        }
        if let Some(peer) = self.standalone_control.revoke_session(clean, "closed") {
            self.disconnect_ticket_peers(&[peer]).await;
        }
        Ok(())
    }

    async fn disconnect_ticket_peers(&self, node_ids: &[String]) {
        if node_ids.is_empty() {
            return;
        }
        let slot = self.node.read().await;
        let Some(node) = slot.as_ref() else {
            return;
        };
        for raw in node_ids {
            if let Ok(peer) = raw.trim().parse::<EndpointId>() {
                node.disconnect_ticket_peer(peer);
            }
        }
    }

    /// Invokes a single `astmora-control` RPC over a standalone invite-code session.
    pub async fn invoke_control_rpc_by_session(
        &self,
        session_id: &str,
        req: astmora_control::ControlRpcRequest,
        timeout: Duration,
    ) -> Result<astmora_control::ControlRpcResponse, String> {
        let session = self
            .standalone_control
            .get_outbound(session_id)
            .ok_or_else(|| "远控会话不存在或已断开，请重新输入邀请码".to_owned())?;
        let auth_bytes = serde_json::to_vec(&session.ticket)
            .map_err(|e| format!("序列化远控票据失败：{e}"))?;

        let node = self
            .active_node()
            .await
            .ok_or_else(|| "Mesh 尚未连接，无法连接远控主机".to_owned())?;
        let (send, recv) = node
            .open_control_stream_direct(&session.host_addr)
            .await
            .map_err(|e| format!("直连远控主机失败：{e}"))?;
        match tokio::time::timeout(
            timeout,
            astmora_control::invoke_control_rpc_with_auth(send, recv, &auth_bytes, &req),
        )
        .await
        {
            Ok(Ok(resp)) => Ok(resp),
            Ok(Err(err)) => Err(format!("远控指令执行失败：{err}")),
            Err(_) => Err("远控指令执行超时".to_owned()),
        }
    }

    /// Opens a full-duplex live H.264/JPEG screen stream over a standalone invite-code session
    /// using the direct `host_addr` returned at redeem time (bypassing Mesh discovery).
    pub async fn open_control_stream_by_session(
        &self,
        session_id: &str,
        start: astmora_control::ControlStreamStart,
    ) -> Result<astmora_control::RemoteControlStream<SendStream, RecvStream>, String> {
        let (stream, _) = self
            .open_control_stream_by_session_with_conn(session_id, start)
            .await?;
        Ok(stream)
    }

    /// Opens a standalone invite-code control stream and also returns its QUIC `Connection`.
    pub async fn open_control_stream_by_session_with_conn(
        &self,
        session_id: &str,
        start: astmora_control::ControlStreamStart,
    ) -> Result<
        (
            astmora_control::RemoteControlStream<SendStream, RecvStream>,
            Connection,
        ),
        String,
    > {
        let session = self
            .standalone_control
            .get_outbound(session_id)
            .ok_or_else(|| "远控会话不存在或已断开，请重新输入邀请码".to_owned())?;
        let auth_bytes = serde_json::to_vec(&session.ticket)
            .map_err(|e| format!("序列化远控票据失败：{e}"))?;

        let node = self
            .active_node()
            .await
            .ok_or_else(|| "Mesh 尚未连接，无法打开远控画面".to_owned())?;
        let (send, recv, conn) = node
            .open_control_stream_direct_with_conn(&session.host_addr)
            .await
            .map_err(|e| format!("连接远控主机画面流失败：{e}"))?;
        match tokio::time::timeout(
            Duration::from_secs(12),
            astmora_control::open_remote_control_stream_with_auth(send, recv, &auth_bytes, &start),
        )
        .await
        {
            Ok(Ok(stream)) => Ok((stream, conn)),
            Ok(Err(err)) => Err(format!("初始化远控画面流失败：{err}")),
            Err(_) => Err("初始化远控画面流超时".to_owned()),
        }
    }

    /// Handles Hub Bell WebSocket push events (`WS /api/v1/events`) for Mesh groups and
    /// standalone remote control (one-time invite auto-rotation, permanent invite revocation,
    /// and real-time session disconnects).
    pub async fn handle_hub_bell_event(&self, ev: HubBellEvent) {
        match ev {
            HubBellEvent::DeviceRevoked { .. } => {
                let _ = self.sync_authorizations().await;
            }
            HubBellEvent::MeshGroupChanged { group_id, reason } => {
                // Run node/TUN/network refresh in the background so `mesh_ip_updated` /
                // `mesh_ip_compacted` immediately refreshes TUN peers & self_ip without blocking
                // the Hub Bell event loop.
                let this = self.clone();
                tokio::spawn(async move {
                    let _ = this.sync_authorizations().await;
                    if let Ok(nodes) = this.list_nodes().await {
                        let _ = this.reconcile_network_with_nodes(&nodes).await;
                    }
                    if let Some(node) = this.active_node().await {
                        let _ = node.sync_relays().await;
                    }
                    this.standalone_control.emit_event(json!({
                        "type": "mesh_group_changed",
                        "group_id": group_id,
                        "reason": reason,
                    }));
                });
            }
            HubBellEvent::RelaysChanged { .. } => {
                if let Some(node) = self.active_node().await {
                    let _ = node.sync_relays().await;
                }
            }
            HubBellEvent::ControlInviteRotated {
                kind,
                version,
                reason,
            } => {
                if kind == ControlInviteKind::Permanent {
                    let kicked = self.standalone_control.sync_permanent_policy(version, true);
                    self.disconnect_ticket_peers(&kicked).await;
                }
                let invites = self.get_control_invites().await.ok();
                self.standalone_control.emit_event(json!({
                    "type": "control_invite_rotated",
                    "kind": kind.as_str(),
                    "version": version,
                    "reason": reason,
                    "invites": invites,
                }));
            }
            HubBellEvent::ControlSessionRevoked { session_id, reason } => {
                if let Some(peer) = self.standalone_control.revoke_session(&session_id, &reason) {
                    self.disconnect_ticket_peers(&[peer]).await;
                }
            }
            HubBellEvent::WebRtcSignal {
                session_id,
                signal_id,
                kind,
                sdp,
                candidate,
                ticket,
                ice_servers,
            } => {
                #[cfg(feature = "desktop-control")]
                {
                    let this = self.clone();
                    tokio::spawn(async move {
                        this.handle_webrtc_signal_bell(
                            session_id,
                            signal_id,
                            kind,
                            sdp,
                            candidate,
                            ticket,
                            ice_servers,
                        )
                        .await;
                    });
                }
                #[cfg(not(feature = "desktop-control"))]
                {
                    let _ = (session_id, signal_id, kind, sdp, candidate, ticket, ice_servers);
                }
            }
            HubBellEvent::EntitlementChanged { reason } => {
                self.bump_entitlement_generation();
                self.standalone_control.emit_event(json!({
                    "type": "entitlement_changed",
                    "reason": reason,
                }));
            }
            _ => {}
        }
    }

    #[cfg(feature = "desktop-control")]
    #[allow(clippy::too_many_arguments)]
    async fn handle_webrtc_signal_bell(
        &self,
        session_id: String,
        signal_id: String,
        kind: String,
        sdp: Option<String>,
        candidate: Option<String>,
        ticket: Option<SignedControlTicket>,
        ice_servers: Vec<String>,
    ) {
        let Ok(hub) = self.active_hub_client().await else {
            return;
        };
        match kind.as_str() {
            "offer" => {
                let Some(offer_sdp) = sdp else {
                    return;
                };
                let Some(ticket) = ticket else {
                    let _ = hub
                        .send_control_webrtc_signal(&astmora_mesh::ControlWebRtcSignalRequest {
                            session_id,
                            signal_id,
                            kind: "error".into(),
                            sdp: None,
                            candidate: None,
                            error: Some("缺少远控票据".into()),
                        })
                        .await;
                    return;
                };
                let (guard, cancel_rx) = match self.standalone_control.verify_webrtc_ticket(&ticket)
                {
                    Ok(pair) => pair,
                    Err((_code, msg)) => {
                        let _ = hub
                            .send_control_webrtc_signal(
                                &astmora_mesh::ControlWebRtcSignalRequest {
                                    session_id,
                                    signal_id,
                                    kind: "error".into(),
                                    sdp: None,
                                    candidate: None,
                                    error: Some(msg),
                                },
                            )
                            .await;
                        return;
                    }
                };
                let (_self_id, host_name) = self.local_device_identity().await;
                let meta = astmora_control::webrtc_host::WebRtcHostMetadata {
                    session_id: session_id.clone(),
                    host_name: if host_name.trim().is_empty() {
                        "本机桌面".to_owned()
                    } else {
                        host_name
                    },
                    host_platform: astmora_control::host_platform().to_owned(),
                };
                match astmora_control::webrtc_host::spawn_webrtc_control_session(
                    offer_sdp,
                    ice_servers,
                    meta,
                    cancel_rx,
                    None,
                )
                .await
                {
                    Ok((handle, mut out_rx)) => {
                        self.standalone_control
                            .insert_webrtc_handle(signal_id.clone(), handle);
                        let standalone = Arc::clone(&self.standalone_control);
                        tokio::spawn(async move {
                            let _guard = guard;
                            while let Some(sig) = out_rx.recv().await {
                                let req = match sig {
                                    astmora_control::webrtc_host::WebRtcOutboundSignal::Answer {
                                        sdp,
                                    } => astmora_mesh::ControlWebRtcSignalRequest {
                                        session_id: session_id.clone(),
                                        signal_id: signal_id.clone(),
                                        kind: "answer".into(),
                                        sdp: Some(sdp),
                                        candidate: None,
                                        error: None,
                                    },
                                    astmora_control::webrtc_host::WebRtcOutboundSignal::Candidate {
                                        candidate,
                                    } => astmora_mesh::ControlWebRtcSignalRequest {
                                        session_id: session_id.clone(),
                                        signal_id: signal_id.clone(),
                                        kind: "candidate".into(),
                                        sdp: None,
                                        candidate: Some(candidate),
                                        error: None,
                                    },
                                    astmora_control::webrtc_host::WebRtcOutboundSignal::Error {
                                        message,
                                    } => astmora_mesh::ControlWebRtcSignalRequest {
                                        session_id: session_id.clone(),
                                        signal_id: signal_id.clone(),
                                        kind: "error".into(),
                                        sdp: None,
                                        candidate: None,
                                        error: Some(message),
                                    },
                                    astmora_control::webrtc_host::WebRtcOutboundSignal::Closed => {
                                        let _ = hub
                                            .send_control_webrtc_signal(
                                                &astmora_mesh::ControlWebRtcSignalRequest {
                                                    session_id: session_id.clone(),
                                                    signal_id: signal_id.clone(),
                                                    kind: "close".into(),
                                                    sdp: None,
                                                    candidate: None,
                                                    error: None,
                                                },
                                            )
                                            .await;
                                        break;
                                    }
                                };
                                let _ = hub.send_control_webrtc_signal(&req).await;
                            }
                            standalone.remove_webrtc_handle(&signal_id);
                        });
                    }
                    Err(err) => {
                        drop(guard);
                        let _ = hub
                            .send_control_webrtc_signal(
                                &astmora_mesh::ControlWebRtcSignalRequest {
                                    session_id,
                                    signal_id,
                                    kind: "error".into(),
                                    sdp: None,
                                    candidate: None,
                                    error: Some(err),
                                },
                            )
                            .await;
                    }
                }
            }
            "candidate" => {
                if let (Some(cand), Some(handle)) = (
                    candidate,
                    self.standalone_control.get_webrtc_handle(&signal_id),
                ) {
                    let _ = handle.add_remote_candidate(cand).await;
                }
            }
            "close" => {
                if let Some(handle) = self.standalone_control.remove_webrtc_handle(&signal_id) {
                    handle.close().await;
                }
            }
            _ => {}
        }
    }

}

fn describe_control_initial_frame(tag: u8, payload: &[u8]) -> (String, bool) {
    match tag {
        astmora_control::FRAME_STREAM_START => ("实时查看并控制本机屏幕".to_owned(), true),
        astmora_control::FRAME_RPC_REQ => {
            let action = serde_json::from_slice::<astmora_control::ControlRpcRequest>(payload)
                .map(|r| r.action)
                .unwrap_or_else(|_| "control.rpc".to_owned());
            let label = match action.as_str() {
                "screen.capture" => "截取本机屏幕画面".to_owned(),
                "input.action" => "发送键鼠或触控输入".to_owned(),
                "clipboard.get" => "读取本机剪贴板".to_owned(),
                "clipboard.set" => "写入本机剪贴板".to_owned(),
                "desktop.ui" | "ui.tree" | "ui.screen" => "读取本机界面元素结构".to_owned(),
                other => format!("执行远控指令（{other}）"),
            };
            (label, false)
        }
        _ => ("发起远程控制请求".to_owned(), false),
    }
}

async fn write_control_consent_denied(
    send: &mut SendStream,
    tag: u8,
    err: &ControlConsentError,
) {
    use tokio::io::AsyncWriteExt as _;
    let msg = err.message();
    if tag == astmora_control::FRAME_RPC_REQ {
        let resp = astmora_control::ControlRpcResponse::err(msg);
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
            "code": err.code(),
            "fatal": true,
            "message": msg,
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

async fn write_control_ticket_error<W: tokio::io::AsyncWrite + Unpin>(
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

/// Builds a native `/astmora/control/1` stream handler backed directly by `astmora-control`
/// (hardware H.264 streaming, screen capture, mouse/keyboard injection, UIA, clipboard, human takeover).
///
/// Authorization policy:
/// 1. Initial frame == `FRAME_CONTROL_AUTH`: standalone invite-code ticket verification via
///    [`StandaloneControlRegistry`] (Hub Ed25519 signature + controller identity + version/revocation).
/// 2. Unauthorized ticket-pending peer without `FRAME_CONTROL_AUTH`: fail-closed 403 reject.
/// 3. Same account or same Device Mesh Group (`peer_auth.is_zero_auth_control()`): **zero-auth**,
///    immediate handoff.
/// 4. Cross-group / different account (`GroupPeer` / `PeerGrant`): **fail-closed** interactive
///    click-to-confirm authorization via [`ControlConsentManager`].
pub(super) fn native_control_handler(
    consent: Arc<ControlConsentManager>,
    peer_cache: Arc<RwLock<MeshPeerCache>>,
    standalone: Arc<StandaloneControlRegistry>,
) -> ControlStreamHandler {
    Arc::new(move |peer_auth, mut send, mut recv| {
        let consent = Arc::clone(&consent);
        let peer_cache = Arc::clone(&peer_cache);
        let standalone = Arc::clone(&standalone);
        Box::pin(async move {
            let (tag, payload) = match astmora_control::read_control_frame(&mut recv).await {
                Ok(pair) => pair,
                Err(_) => return,
            };

            // Branch 1: Standalone invite-code ticket authentication (works for both strangers
            // and same-mesh peers who explicitly dialed via an invite code).
            if tag == astmora_control::FRAME_CONTROL_AUTH {
                match standalone.verify_and_enter_inbound(&peer_auth, &payload) {
                    Ok((_session_guard, mut cancel_rx)) => {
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
                        // Peek the follow-up frame tag (if sent in the same flight) so RPC callers
                        // receive `FRAME_RPC_RESP` and screen viewers receive `FRAME_STREAM_EVENT`.
                        let follow_tag = tokio::time::timeout(
                            Duration::from_millis(500),
                            astmora_control::read_control_frame(&mut recv),
                        )
                        .await
                        .ok()
                        .and_then(Result::ok)
                        .map(|(t, _)| t)
                        .unwrap_or(astmora_control::FRAME_STREAM_START);
                        write_control_ticket_error(&mut send, follow_tag, code, &msg).await;
                        return;
                    }
                }
            }

            // Branch 2: Unauthorized peer connecting on ALPN_CONTROL without a valid control ticket.
            if peer_auth.is_control_ticket_pending {
                write_control_ticket_error(
                    &mut send,
                    tag,
                    "ticket_required",
                    "需要有效的远控邀请码票据才能建立远程控制连接",
                )
                .await;
                return;
            }

            // Branch 3: Same-account / same-Mesh-group devices get zero-authorization remote control.
            if peer_auth.is_zero_auth_control() {
                astmora_control::handle_control_stream_with_initial_frame(send, recv, tag, payload)
                    .await;
                return;
            }

            // Branch 4: Cross-group peer -> interactive click-to-confirm authorization.
            let (request_desc, is_stream) = describe_control_initial_frame(tag, &payload);
            let (peer_name, relation_label) = peer_cache
                .read()
                .ok()
                .and_then(|cache| {
                    cache
                        .nodes
                        .iter()
                        .find(|n| n.node_id == peer_auth.remote_node_id)
                        .map(|n| {
                            let rel = match n.relation {
                                PeerRelation::SelfAccount | PeerRelation::MeshGroup => "同组网设备",
                                PeerRelation::GroupPeer => "跨组协作成员",
                                PeerRelation::PeerGrant => "跨组授权设备",
                            };
                            (n.name.clone(), rel)
                        })
                })
                .unwrap_or_else(|| (String::new(), "外部组网设备"));

            let _lease_guard = match consent.check_or_request(
                &peer_auth,
                &peer_name,
                relation_label,
                &request_desc,
                is_stream,
            ) {
                ControlConsentCheck::Immediate(guard) => guard,
                ControlConsentCheck::Denied(err) => {
                    write_control_consent_denied(&mut send, tag, &err).await;
                    return;
                }
                ControlConsentCheck::Pending(waiter) => {
                    if is_stream {
                        let ev = json!({
                            "type": "approval_pending",
                            "approval_id": waiter.approval_id(),
                            "message": "已向对方发送跨组远程控制请求，等待对方点击确认授权…",
                        });
                        if let Ok(bytes) = serde_json::to_vec(&ev) {
                            if astmora_control::write_control_frame(
                                &mut send,
                                astmora_control::FRAME_STREAM_EVENT,
                                &bytes,
                            )
                            .await
                            .is_err()
                            {
                                return;
                            }
                        }
                    }

                    let decision = tokio::select! {
                        biased;
                        res = waiter.wait() => res,
                        _ = send.stopped() => {
                            // Caller closed the stream while waiting -> dropping `waiter`
                            // automatically cancels the host confirmation popup.
                            return;
                        }
                    };
                    match decision {
                        Ok(guard) => {
                            if is_stream {
                                let ev = json!({
                                    "type": "approval_granted",
                                    "message": "对方已确认远程控制授权，正在建立画面…",
                                });
                                if let Ok(bytes) = serde_json::to_vec(&ev) {
                                    let _ = astmora_control::write_control_frame(
                                        &mut send,
                                        astmora_control::FRAME_STREAM_EVENT,
                                        &bytes,
                                    )
                                    .await;
                                }
                            }
                            guard
                        }
                        Err(err) => {
                            write_control_consent_denied(&mut send, tag, &err).await;
                            return;
                        }
                    }
                }
            };

            astmora_control::handle_control_stream_with_initial_frame(send, recv, tag, payload)
                .await;
        })
    })
}

