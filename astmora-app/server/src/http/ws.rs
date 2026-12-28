use std::{
    collections::{HashMap, VecDeque},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use axum::{
    extract::{
        ws::{Message, WebSocket, WebSocketUpgrade},
        Extension, State,
    },
    response::IntoResponse,
};
use futures::{SinkExt, StreamExt};
use serde_json::{json, Value};
use tokio::sync::{broadcast, mpsc};

use crate::{
    browser::{BrowserManager, StreamEvent},
    bus::BusSignal,
    devices::{DeviceCapabilities, DeviceConnectionGuard},
    domain::{SessionEngine, MAIN_SESSION_ID},
    llm::{AcpAgentInfo, AcpEvent, AcpTurnOutcome},
    runtime::{
        BroadcastEvent, McpBridgeContext, McpBridgeResponse, Runtime, RuntimeEvent, TurnRequest,
    },
};

use super::{
    annotate_sessions_with_live_status, normalize_session_id, resolve_agent_device_name, AppState,
};

/// Upper bound of buffered frames per `(agent_id, session_id)` — aligned with the web
/// client's `RUN_FRAME_LIMIT`.
pub(crate) const REPLAY_MAX_FRAMES: usize = 4_000;
/// Upper bound of retained session buffers (evicts the oldest finished ones first).
const REPLAY_MAX_SESSIONS: usize = 128;
/// A just-finished turn stays replayable for this long so a refresh or attach-mode reconnect
/// right after completion still restores the execution trace and the streamed answer.
const REPLAY_DONE_GRACE: Duration = Duration::from_secs(60);

/// One `agent_stream` payload after the single-point sequencing pass. Live pushes and
/// `replay_run_request` replays carry the exact same `seq`, which makes the client-side
/// `(seq, part)` de-duplication idempotent even when replay and live frames interleave.
#[derive(Clone, Debug)]
pub struct SequencedAgentStreamFrame {
    pub agent_id: String,
    pub session_id: String,
    pub seq: u64,
    pub event: Value,
}

#[derive(Clone, Debug)]
pub(crate) struct BufferedRunFrame {
    pub(crate) seq: u64,
    pub(crate) event: Value,
}

#[derive(Default)]
struct SessionReplayBuffer {
    next_seq: u64,
    frames: VecDeque<BufferedRunFrame>,
    done: bool,
    finished_at: Option<Instant>,
    updated_at: Option<Instant>,
}

/// Bounded in-memory replay buffer plus the single point that assigns the global `seq`
/// for every `agent_stream` frame of a turn.
pub struct RunReplayHub {
    runtime: Runtime,
    buffers: Mutex<HashMap<(String, String), SessionReplayBuffer>>,
    tx: broadcast::Sender<SequencedAgentStreamFrame>,
}

impl RunReplayHub {
    pub(crate) fn new(runtime: Runtime) -> Arc<Self> {
        let (tx, _rx) = broadcast::channel(2_048);
        let hub = Arc::new(Self {
            runtime: runtime.clone(),
            buffers: Mutex::new(HashMap::new()),
            tx,
        });
        // Spawn the single forwarding task when a Tokio runtime is available. Synchronous
        // unit tests construct the hub without a reactor and drive `record_event` directly.
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            let pump = hub.clone();
            handle.spawn(async move {
                let mut rx = pump.runtime.subscribe_events();
                loop {
                    match rx.recv().await {
                        Ok(BroadcastEvent { agent_id, event }) => {
                            pump.record_event(&agent_id, &event);
                        }
                        Err(broadcast::error::RecvError::Lagged(_)) => continue,
                        Err(broadcast::error::RecvError::Closed) => break,
                    }
                }
            });
        }
        hub
    }

    pub(crate) fn subscribe(&self) -> broadcast::Receiver<SequencedAgentStreamFrame> {
        self.tx.subscribe()
    }

    /// Deterministically sequence one runtime event: buffer it, then broadcast it.
    pub(crate) fn record_event(&self, agent_id: &str, event: &RuntimeEvent) {
        let Some((session_id, ws_event)) = runtime_event_to_ws(event) else {
            return;
        };
        let starts_turn = matches!(event, RuntimeEvent::TurnStart { .. });
        let ends_turn = matches!(
            event,
            RuntimeEvent::Done { .. } | RuntimeEvent::Error { .. }
        );
        let frame = {
            let mut buffers = self.buffers.lock().expect("replay hub poisoned");
            let key = (agent_id.to_owned(), session_id.clone());
            if starts_turn {
                // A new turn starts a fresh frame window, but `next_seq` stays monotonic
                // across turns and connections so clients never see a wrap-around.
                if let Some(buf) = buffers.get_mut(&key) {
                    buf.frames.clear();
                    buf.done = false;
                    buf.finished_at = None;
                }
            }
            let buf = buffers.entry(key.clone()).or_default();
            buf.next_seq += 1;
            let seq = buf.next_seq;
            buf.frames.push_back(BufferedRunFrame {
                seq,
                event: ws_event.clone(),
            });
            while buf.frames.len() > REPLAY_MAX_FRAMES {
                // Keep the opening `turn_started`: it carries the user entry id a
                // reloaded page needs to anchor the turn.
                let keeps_turn_start = buf.frames.len() >= 2
                    && buf
                        .frames
                        .front()
                        .map(|f| f.event["type"] == "turn_started")
                        .unwrap_or(false);
                if keeps_turn_start {
                    buf.frames.remove(1);
                } else {
                    buf.frames.pop_front();
                }
            }
            buf.updated_at = Some(Instant::now());
            if ends_turn {
                buf.done = true;
                buf.finished_at = Some(Instant::now());
            }
            if buffers.len() > REPLAY_MAX_SESSIONS {
                let oldest_done = buffers
                    .iter()
                    .filter(|(_, b)| b.done)
                    .min_by_key(|(_, b)| b.finished_at)
                    .map(|(k, _)| k.clone());
                let victim = oldest_done.or_else(|| {
                    // Nothing finished yet: drop the least recently updated buffer so the
                    // map stays bounded even while every turn is still open.
                    buffers
                        .iter()
                        .filter(|(k, _)| **k != key)
                        .min_by_key(|(_, b)| b.updated_at)
                        .map(|(k, _)| k.clone())
                });
                if let Some(victim) = victim {
                    buffers.remove(&victim);
                }
            }
            SequencedAgentStreamFrame {
                agent_id: agent_id.to_owned(),
                session_id,
                seq,
                event: ws_event,
            }
        };
        let _ = self.tx.send(frame);
    }

    /// Buffered frames for one session when the turn is still running or finished recently.
    pub(crate) fn replay_snapshot(
        &self,
        agent_id: &str,
        session_id: &str,
    ) -> (u64, Vec<BufferedRunFrame>) {
        self.replay_snapshot_at(agent_id, session_id, Instant::now())
    }

    pub(crate) fn replay_snapshot_at(
        &self,
        agent_id: &str,
        session_id: &str,
        now: Instant,
    ) -> (u64, Vec<BufferedRunFrame>) {
        let buffers = self.buffers.lock().expect("replay hub poisoned");
        let Some(buf) = buffers.get(&(agent_id.to_owned(), session_id.to_owned())) else {
            return (0, Vec::new());
        };
        let live = self.runtime.is_session_active(agent_id, session_id);
        let recently_done = buf
            .finished_at
            .map(|at| now.saturating_duration_since(at) <= REPLAY_DONE_GRACE)
            .unwrap_or(false);
        let fresh_open = !buf.done
            && buf
                .updated_at
                .map(|at| now.saturating_duration_since(at) <= REPLAY_DONE_GRACE)
                .unwrap_or(false);
        if !(live || recently_done || fresh_open) {
            return (0, Vec::new());
        }
        let max_seq = buf.frames.back().map(|f| f.seq).unwrap_or(0);
        (max_seq, buf.frames.iter().cloned().collect())
    }

    #[cfg(test)]
    fn finished_at(&self, agent_id: &str, session_id: &str) -> Option<Instant> {
        let buffers = self.buffers.lock().expect("replay hub poisoned");
        buffers
            .get(&(agent_id.to_owned(), session_id.to_owned()))
            .and_then(|b| b.finished_at)
    }
}

/// Unified WebSocket `/ws` endpoint powering `clients/cli` (`astmora` TUI & `astmora send`),
/// `clients/app` live `watchEvents`, and mobile/desktop clients directly on `astmora-next-server`.
pub async fn ws_handler(
    ws: WebSocketUpgrade,
    State(state): State<AppState>,
    Extension(browser): Extension<BrowserManager>,
    Extension(replay_hub): Extension<Arc<RunReplayHub>>,
    groups: Option<Extension<crate::groups::GroupManager>>,
    mesh_peer: Option<Extension<crate::mesh::MeshPeerContext>>,
    connect_info: Option<Extension<axum::extract::ConnectInfo<std::net::SocketAddr>>>,
) -> impl IntoResponse {
    let groups = groups.map(|Extension(g)| g);
    let mesh_peer = mesh_peer.map(|Extension(ctx)| ctx);
    // Remote LAN peer IP: lets phones match shared-ACP devices against auto-discovered hosts
    // even when the client does not report `deviceAddress` itself.
    let peer_ip = if mesh_peer.is_some() {
        None
    } else {
        connect_info
            .map(|Extension(axum::extract::ConnectInfo(addr))| addr.ip())
            .filter(|ip| !ip.is_loopback() && !ip.is_unspecified())
            .map(|ip| ip.to_canonical().to_string())
    };
    ws.on_upgrade(move |socket| {
        handle_socket(
            socket, state, browser, replay_hub, groups, mesh_peer, peer_ip,
        )
    })
}

async fn handle_socket(
    socket: WebSocket,
    state: AppState,
    browser: BrowserManager,
    replay_hub: Arc<RunReplayHub>,
    groups: Option<crate::groups::GroupManager>,
    mesh_peer: Option<crate::mesh::MeshPeerContext>,
    peer_ip: Option<String>,
) {
    let (mut ws_tx, mut ws_rx) = socket.split();
    let (out_tx, mut out_rx) = mpsc::unbounded_channel::<String>();

    let writer = tokio::spawn(async move {
        let mut ping_tick = tokio::time::interval(Duration::from_secs(20));
        ping_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        ping_tick.tick().await;
        loop {
            tokio::select! {
                maybe_text = out_rx.recv() => {
                    let Some(text) = maybe_text else {
                        break;
                    };
                    match tokio::time::timeout(
                        Duration::from_secs(10),
                        ws_tx.send(Message::Text(text.into())),
                    )
                    .await
                    {
                        Ok(Ok(())) => {}
                        _ => break,
                    }
                }
                _ = ping_tick.tick() => {
                    match tokio::time::timeout(
                        Duration::from_secs(10),
                        ws_tx.send(Message::Ping(Vec::new().into())),
                    )
                    .await
                    {
                        Ok(Ok(())) => {}
                        _ => break,
                    }
                }
            }
        }
    });

    // Forward runtime-wide BroadcastEvents into `agent_stream` WebSocket frames,
    // workbench AttentionBus signals into top-level `choice` / `service_notices` frames,
    // and host-level E2EE group chat signals into top-level `group` frames (for local & same-owner/paired clients).
    let allow_group_push = mesh_peer
        .as_ref()
        .map(|ctx| ctx.is_trusted_mesh())
        .unwrap_or(true);
    let mut rt_rx = state.runtime.subscribe_events();
    let mut replay_rx = replay_hub.subscribe();
    let mut bus_rx = state.bus.subscribe();
    let mut browser_rx = browser.subscribe_global_events();
    let mut group_rx = if allow_group_push {
        groups.as_ref().map(|g| g.subscribe_signals())
    } else {
        None
    };
    let devices_for_fwd = state.devices.clone();
    let bus_for_fwd = state.bus.clone();
    let socket_identity: Arc<Mutex<Option<(String, String)>>> = Arc::new(Mutex::new(None));
    let identity_for_fwd = socket_identity.clone();
    let bus_out = out_tx.clone();
    let forwarder = tokio::spawn(async move {
        let routing_for_this_socket = || {
            let id_guard = identity_for_fwd.lock().ok().and_then(|g| g.clone());
            let (dev, conn) = match id_guard.as_ref() {
                Some((d, c)) => (Some(d.as_str()), Some(c.as_str())),
                None => (None, None),
            };
            devices_for_fwd
                .compute_decision_routing()
                .for_socket(dev, conn)
        };
        let mut rt_open = true;
        let mut replay_open = true;
        let mut bus_open = true;
        let mut browser_open = true;
        let mut group_open = group_rx.is_some();
        while rt_open || replay_open || bus_open || browser_open || group_open {
            tokio::select! {
                res = async {
                    match group_rx.as_mut() {
                        Some(rx) => rx.recv().await,
                        None => std::future::pending().await,
                    }
                }, if group_open => {
                    match res {
                        Ok(sig) => {
                            let mut group_frame = json!({
                                "type": "group",
                                "event": sig.event,
                                "group_id": sig.group_id,
                                "seq": sig.seq,
                                "node_id": sig.node_id,
                                "agent_id": sig.agent_id,
                                "agent_name": sig.agent_name,
                                "typing": sig.typing,
                                "expires_at": sig.expires_at,
                                "error": sig.error,
                                "group_name": sig.group_name,
                                "sender_name": sig.sender_name,
                                "preview": sig.preview,
                                "mentioned_me": sig.mentioned_me,
                                "muted": sig.muted,
                                "self_sent": sig.self_sent,
                                "search_count": sig.search_count,
                                "tool_count": sig.tool_count,
                                "active_tool": sig.active_tool,
                                "tool_preview": sig.tool_preview,
                                "started_at": sig.started_at,
                            });
                            if (sig.event == "message" || sig.event == "join_request")
                                && sig.self_sent != Some(true)
                            {
                                group_frame["routing"] = routing_for_this_socket();
                            }
                            if bus_out.send(group_frame.to_string()).is_err() {
                                break;
                            }
                        }
                        Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                            let group_ping = json!({
                                "type": "group",
                                "event": "updated",
                                "group_id": "",
                            });
                            if bus_out.send(group_ping.to_string()).is_err() {
                                break;
                            }
                        }
                        Err(tokio::sync::broadcast::error::RecvError::Closed) => {
                            group_open = false;
                        }
                    }
                }
                res = browser_rx.recv(), if browser_open => {
                    match res {
                        Ok(StreamEvent::AgentOpened { agent_id, url, title }) => {
                            let browser_frame = json!({
                                "type": "browser",
                                "action": "open",
                                "agent_id": agent_id,
                                "url": url,
                                "display_url": url,
                                "title": title,
                            });
                            if bus_out.send(browser_frame.to_string()).is_err() {
                                break;
                            }
                        }
                        Ok(_) | Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {}
                        Err(tokio::sync::broadcast::error::RecvError::Closed) => {
                            browser_open = false;
                        }
                    }
                }
                res = rt_rx.recv(), if rt_open => {
                    match res {
                        Ok(BroadcastEvent { agent_id, event }) => {
                            if !allow_group_push {
                                let is_group_session = event
                                    .session_id()
                                    .is_some_and(|s| s.starts_with("group-"))
                                    || event
                                        .parent_session_id()
                                        .is_some_and(|s| s.starts_with("group-"));
                                if is_group_session {
                                    continue;
                                }
                            }
                            if matches!(
                                event,
                                RuntimeEvent::ApprovalRequired { .. }
                                    | RuntimeEvent::ApprovalResolved { .. }
                            ) {
                                let suppress_approval = matches!(
                                    &event,
                                    RuntimeEvent::ApprovalRequired {
                                        risk,
                                        approval_key,
                                        category,
                                        source,
                                        ..
                                    } if bus_for_fwd.should_intercept_approval(
                                        &agent_id,
                                        *risk,
                                        Some(approval_key.as_str()),
                                        category.as_deref(),
                                        source.as_deref(),
                                    )
                                );
                                if !suppress_approval {
                                    let mut approval_frame = json!({
                                        "type": "approval",
                                        "agent_id": agent_id,
                                        "event": event,
                                    });
                                    if matches!(event, RuntimeEvent::ApprovalRequired { .. }) {
                                        approval_frame["routing"] = routing_for_this_socket();
                                    }
                                    if bus_out.send(approval_frame.to_string()).is_err() {
                                        break;
                                    }
                                }
                            }
                            if matches!(
                                event,
                                RuntimeEvent::CredentialRequired { .. }
                                    | RuntimeEvent::CredentialResolved { .. }
                            ) {
                                let mut cred_frame = json!({
                                    "type": "credential_request",
                                    "agent_id": agent_id,
                                    "event": event,
                                });
                                if matches!(event, RuntimeEvent::CredentialRequired { .. }) {
                                    cred_frame["routing"] = routing_for_this_socket();
                                }
                                if bus_out.send(cred_frame.to_string()).is_err() {
                                    break;
                                }
                            }
                            if let RuntimeEvent::BrowserOpen {
                                ref session_id,
                                ref url,
                                ref display_url,
                                ref title,
                            } = event
                            {
                                let browser_frame = json!({
                                    "type": "browser",
                                    "action": "open",
                                    "agent_id": agent_id,
                                    "session_id": session_id,
                                    "url": url,
                                    "display_url": display_url,
                                    "title": title,
                                });
                                if bus_out.send(browser_frame.to_string()).is_err() {
                                    break;
                                }
                            }
                            let skip_board_for_intercepted_approval = matches!(
                                &event,
                                RuntimeEvent::ApprovalRequired {
                                    risk,
                                    approval_key,
                                    category,
                                    source,
                                    ..
                                } if bus_for_fwd.should_intercept_approval(
                                    &agent_id,
                                    *risk,
                                    Some(approval_key.as_str()),
                                    category.as_deref(),
                                    source.as_deref(),
                                )
                            );
                            if !skip_board_for_intercepted_approval
                                && matches!(
                                    event,
                                    RuntimeEvent::BoardUpdated { .. }
                                    | RuntimeEvent::AttentionUpdated { .. }
                                    | RuntimeEvent::SessionForked { .. }
                                    | RuntimeEvent::SessionFinished { .. }
                                    | RuntimeEvent::HubDelegated { .. }
                                    | RuntimeEvent::HubDelegationFinished { .. }
                                    | RuntimeEvent::CompactScheduled { .. }
                                    | RuntimeEvent::CompactCompleted { .. }
                                    | RuntimeEvent::ApprovalRequired { .. }
                                    | RuntimeEvent::ApprovalResolved { .. }
                                    | RuntimeEvent::CredentialRequired { .. }
                                    | RuntimeEvent::CredentialResolved { .. }
                                    | RuntimeEvent::SecurityBlocked { .. }
                                    | RuntimeEvent::ScheduleCreated { .. }
                                    | RuntimeEvent::ScheduleFired { .. }
                                    | RuntimeEvent::ScheduleCancelled { .. }
                                    | RuntimeEvent::AgentMutated { .. }
                                    | RuntimeEvent::DirectLinkChanged { .. }
                                    | RuntimeEvent::TurnStart { .. }
                                    | RuntimeEvent::Done { .. }
                            ) {
                                let board_frame = json!({
                                    "type": "board",
                                    "agent_id": agent_id,
                                    "event": event,
                                });
                                if bus_out.send(board_frame.to_string()).is_err() {
                                    break;
                                }
                            }
                        }
                        Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                            let resync = json!({
                                "type": "session",
                                "message": { "type": "resync" }
                            });
                            if bus_out.send(resync.to_string()).is_err() {
                                break;
                            }
                        }
                        Err(tokio::sync::broadcast::error::RecvError::Closed) => {
                            rt_open = false;
                        }
                    }
                }
                res = replay_rx.recv(), if replay_open => {
                    match res {
                        Ok(frame) => {
                            if !allow_group_push && frame.session_id.starts_with("group-") {
                                continue;
                            }
                            let payload = json!({
                                "type": "session",
                                "message": {
                                    "type": "agent_stream",
                                    "payload": {
                                        "agentId": frame.agent_id,
                                        "session": frame.session_id,
                                        "seq": frame.seq,
                                        "part": 0,
                                        "replay": false,
                                        "event": frame.event,
                                    }
                                }
                            });
                            if bus_out.send(payload.to_string()).is_err() {
                                break;
                            }
                        }
                        Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                            let resync = json!({
                                "type": "session",
                                "message": { "type": "resync" }
                            });
                            if bus_out.send(resync.to_string()).is_err() {
                                break;
                            }
                        }
                        Err(tokio::sync::broadcast::error::RecvError::Closed) => {
                            replay_open = false;
                        }
                    }
                }
                res = bus_rx.recv(), if bus_open => {
                    match res {
                        Ok(BusSignal::Choice {
                            event,
                            id,
                            status,
                            choice,
                        }) => {
                            let mut frame = json!({
                                "type": "choice",
                                "event": event,
                                "id": id,
                                "status": status,
                                "choice": choice,
                            });
                            if event == "created" {
                                frame["routing"] = routing_for_this_socket();
                            }
                            if bus_out.send(frame.to_string()).is_err() {
                                break;
                            }
                        }
                        Ok(BusSignal::ServiceNotices { unread_count }) => {
                            let frame = json!({
                                "type": "service_notices",
                                "unread_count": unread_count,
                            });
                            if bus_out.send(frame.to_string()).is_err() {
                                break;
                            }
                        }
                        Ok(BusSignal::ApprovalEscalated { agent_id, approval }) => {
                            let frame = json!({
                                "type": "approval",
                                "agent_id": agent_id,
                                "event": approval,
                                "routing": routing_for_this_socket(),
                            });
                            if bus_out.send(frame.to_string()).is_err() {
                                break;
                            }
                        }
                        Ok(BusSignal::HubGatekeeperUpdated) => {
                            let frame = json!({
                                "type": "hub_gatekeeper",
                            });
                            if bus_out.send(frame.to_string()).is_err() {
                                break;
                            }
                        }
                        Ok(BusSignal::HubBrainsUpdated { payload }) => {
                            let frame = json!({
                                "type": "hub_brains",
                                "payload": payload,
                            });
                            if bus_out.send(frame.to_string()).is_err() {
                                break;
                            }
                        }
                        Ok(BusSignal::WorkTasksUpdated { payload }) => {
                            let frame = json!({
                                "type": "work_tasks",
                                "payload": payload,
                            });
                            if bus_out.send(frame.to_string()).is_err() {
                                break;
                            }
                        }
                        Ok(BusSignal::VoiceCall { event, call }) => {
                            let frame = json!({
                                "type": "voice_call",
                                "event": event,
                                "call": call,
                            });
                            if bus_out.send(frame.to_string()).is_err() {
                                break;
                            }
                        }
                        Ok(BusSignal::PetProactive { .. }) => {}
                        Ok(BusSignal::DeviceControl { payload }) => {
                            let frame = json!({
                                "type": "device_control",
                                "payload": payload,
                            });
                            if bus_out.send(frame.to_string()).is_err() {
                                break;
                            }
                        }
                        Ok(BusSignal::ExternalVoiceState { .. }) => {}
                        Ok(BusSignal::RobotProfileUpdated { payload }) => {
                            let frame = json!({
                                "type": "robot_profile",
                                "profile": payload,
                            });
                            if bus_out.send(frame.to_string()).is_err() {
                                break;
                            }
                        }
                        Ok(BusSignal::NoticePublished { .. }) => {}
                        Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                            let notice_ping = json!({ "type": "service_notices" });
                            let choice_ping = json!({ "type": "choice" });
                            if bus_out.send(notice_ping.to_string()).is_err()
                                || bus_out.send(choice_ping.to_string()).is_err()
                            {
                                break;
                            }
                        }
                        Err(tokio::sync::broadcast::error::RecvError::Closed) => {
                            bus_open = false;
                        }
                    }
                }
            }
        }
    });

    let mut device_guard: Option<DeviceConnectionGuard> = None;

    loop {
        if writer.is_finished() {
            break;
        }
        let Ok(next_item) = tokio::time::timeout(Duration::from_secs(60), ws_rx.next()).await
        else {
            break;
        };
        let Some(incoming) = next_item else {
            break;
        };
        let Ok(msg) = incoming else {
            break;
        };
        match msg {
            Message::Text(text) => {
                if let Ok(value) = serde_json::from_str::<Value>(text.as_str()) {
                    handle_client_frame(
                        &state,
                        &replay_hub,
                        mesh_peer.as_ref(),
                        peer_ip.as_deref(),
                        &out_tx,
                        &mut device_guard,
                        &socket_identity,
                        value,
                    )
                    .await;
                }
            }
            Message::Pong(_) => {
                if let Some(guard) = device_guard.as_ref() {
                    state.devices.touch_last_seen(guard.device_id());
                }
            }
            Message::Close(_) => break,
            _ => {}
        }
    }

    if let Ok(mut guard) = socket_identity.lock() {
        *guard = None;
    }
    drop(device_guard);
    forwarder.abort();
    drop(out_tx);
    let _ = writer.await;
}

async fn handle_client_frame(
    state: &AppState,
    replay_hub: &Arc<RunReplayHub>,
    mesh_peer: Option<&crate::mesh::MeshPeerContext>,
    peer_ip: Option<&str>,
    out_tx: &mpsc::UnboundedSender<String>,
    device_guard: &mut Option<DeviceConnectionGuard>,
    socket_identity: &Arc<Mutex<Option<(String, String)>>>,
    frame: Value,
) {
    let kind = frame.get("type").and_then(Value::as_str).unwrap_or("");
    if kind == "ping" {
        if let Some(guard) = device_guard.as_ref() {
            state.devices.touch_last_seen(guard.device_id());
        }
        let _ = out_tx.send(json!({ "type": "pong" }).to_string());
        return;
    }
    if kind == "presence" {
        if let Some(guard) = device_guard.as_ref() {
            let focused = frame
                .get("focused")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let visible = frame
                .get("visible")
                .and_then(Value::as_bool)
                .unwrap_or(focused);
            let interactive = frame.get("interactive").and_then(Value::as_bool);
            state.devices.update_connection_presence(
                guard.device_id(),
                guard.connection_id(),
                focused,
                visible,
                interactive,
            );
        }
        return;
    }
    if kind == "hello" {
        let client_id = frame
            .get("clientId")
            .and_then(Value::as_str)
            .unwrap_or("client");
        let client_type = frame
            .get("clientType")
            .and_then(Value::as_str)
            .unwrap_or("browser");
        let explicit_kind = frame.get("kind").and_then(Value::as_str);
        let name = frame.get("name").and_then(Value::as_str);
        let device_address = frame
            .get("deviceAddress")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .or(peer_ip);
        let hands = frame.get("hands").and_then(Value::as_bool).unwrap_or(false);
        let control = frame
            .get("control")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let full_disk = frame
            .get("fullDisk")
            .or_else(|| frame.get("full_disk"))
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let interactive = frame
            .get("interactive")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let focused = frame
            .get("focused")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let visible = frame
            .get("visible")
            .and_then(Value::as_bool)
            .unwrap_or(focused);
        let os = frame
            .get("os")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned);
        let workspace = frame
            .get("workspace")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned);
        let acp_agents: Vec<AcpAgentInfo> = frame
            .get("acpAgents")
            .or_else(|| frame.get("acp_agents"))
            .cloned()
            .and_then(|v| serde_json::from_value(v).ok())
            .unwrap_or_default();
        let acp_count = acp_agents.len();

        // Replace any prior guard on this same socket before re-registering.
        if let Ok(mut guard) = socket_identity.lock() {
            *guard = None;
        }
        *device_guard = None;
        let connection_id = match state.devices.register_connection_with_caps(
            client_id,
            client_type,
            explicit_kind,
            name,
            device_address,
            DeviceCapabilities {
                hands,
                control,
                full_disk,
                os,
                workspace,
                acp_agents,
                mesh_node_id: mesh_peer.map(|ctx| ctx.remote_node_id.clone()),
                interactive,
                focused,
                visible,
            },
            out_tx.clone(),
        ) {
            Ok(guard) => {
                let conn_id = guard.connection_id().to_owned();
                if let Ok(mut slot) = socket_identity.lock() {
                    *slot = Some((guard.device_id().to_owned(), conn_id.clone()));
                }
                *device_guard = Some(guard);
                conn_id
            }
            Err(_) => String::new(),
        };

        let _ = out_tx.send(
            json!({
                "type": "hello.ok",
                "clientId": client_id,
                "deviceId": client_id,
                "connectionId": connection_id,
                "hands": hands,
                "control": control,
                "acpAgentsCount": acp_count,
                "protocolVersion": 1,
                "service": "astmora-next-server",
            })
            .to_string(),
        );
        return;
    }

    // Bidirectional Hands & Remote ACP response/tunnel frames from registered CLI / desktop nodes.
    match kind {
        "device_result" => {
            let request_id = frame.get("requestId").and_then(Value::as_str).unwrap_or("");
            let ok = frame.get("ok").and_then(Value::as_bool).unwrap_or(false);
            let result = frame.get("result").cloned().unwrap_or(Value::Null);
            if !request_id.is_empty() {
                state.devices.resolve_command_result(request_id, ok, result);
            }
            return;
        }
        "acp_probe_result" => {
            let request_id = frame.get("requestId").and_then(Value::as_str).unwrap_or("");
            let agent: Option<AcpAgentInfo> = frame
                .get("agent")
                .cloned()
                .and_then(|v| serde_json::from_value(v).ok());
            if !request_id.is_empty() {
                state.devices.resolve_acp_probe_result(request_id, agent);
            }
            return;
        }
        "acp_event" => {
            let turn_id = frame.get("turnId").and_then(Value::as_str).unwrap_or("");
            if !turn_id.is_empty() {
                if let Some(ev) = frame
                    .get("event")
                    .cloned()
                    .and_then(|v| serde_json::from_value::<AcpEvent>(v).ok())
                {
                    state.devices.push_acp_event(turn_id, ev);
                }
            }
            return;
        }
        "acp_turn_done" => {
            let turn_id = frame.get("turnId").and_then(Value::as_str).unwrap_or("");
            let ok = frame.get("ok").and_then(Value::as_bool).unwrap_or(false);
            let outcome: Option<AcpTurnOutcome> = frame
                .get("outcome")
                .cloned()
                .and_then(|v| serde_json::from_value(v).ok());
            let error = frame
                .get("error")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned);
            if !turn_id.is_empty() {
                state.devices.resolve_acp_turn(turn_id, ok, outcome, error);
            }
            return;
        }
        "acp_catalog_update" => {
            if let Some(guard) = device_guard.as_ref() {
                let agents: Vec<AcpAgentInfo> = frame
                    .get("acpAgents")
                    .or_else(|| frame.get("acp_agents"))
                    .cloned()
                    .and_then(|v| serde_json::from_value(v).ok())
                    .unwrap_or_default();
                state.devices.update_connection_acp_agents(
                    guard.device_id(),
                    guard.connection_id(),
                    agents,
                );
            }
            return;
        }
        "acp_mcp_request" => {
            let request_id = frame
                .get("requestId")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            let agent_id = frame
                .get("agentId")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            let query_str = frame
                .get("query")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned);
            let payload = frame.get("payload").cloned().unwrap_or(Value::Null);
            let runtime = state.runtime.clone();
            let reply_tx = out_tx.clone();
            tokio::spawn(async move {
                let token = runtime.mcp_bridge_token();
                let ctx = parse_mcp_query(query_str.as_deref());
                let (status, body) = match runtime
                    .handle_mcp_bridge_request_with_context(
                        &agent_id,
                        token.as_deref(),
                        &payload,
                        &ctx,
                    )
                    .await
                {
                    McpBridgeResponse::Unauthorized(b) => (401u16, Some(b)),
                    McpBridgeResponse::NotFound(b) => (404u16, Some(b)),
                    McpBridgeResponse::Accepted => (202u16, None),
                    McpBridgeResponse::Ok(b) => (200u16, Some(b)),
                };
                let _ = reply_tx.send(
                    json!({
                        "type": "acp_mcp_response",
                        "requestId": request_id,
                        "status": status,
                        "body": body,
                    })
                    .to_string(),
                );
            });
            return;
        }
        _ => {}
    }

    if kind != "session" {
        return;
    }
    let Some(message) = frame.get("message") else {
        return;
    };
    let req_type = message.get("type").and_then(Value::as_str).unwrap_or("");
    let request_id = message
        .get("requestId")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();

    match req_type {
        "fetch_agents_request" => {
            let resp = match state.runtime.agents().list() {
                Ok(agents) => {
                    let entries: Vec<Value> = agents
                        .into_iter()
                        .map(|a| {
                            let status = if state.runtime.is_agent_active(&a.id) {
                                "running"
                            } else {
                                "idle"
                            };
                            let sessions = annotate_sessions_with_live_status(
                                &state.runtime,
                                &a.id,
                                &state.runtime.sessions().list(&a.id).unwrap_or_default(),
                            );
                            let device_name =
                                resolve_agent_device_name(&state, a.device_id.as_deref());
                            json!({
                                "id": a.id,
                                "name": a.name,
                                "nickname": a.nickname,
                                "status": status,
                                "is_hub": a.is_hub,
                                "description": a.description,
                                "device_id": a.device_id,
                                "device_name": device_name,
                                "plugins": a.plugins,
                                "trigger": a.trigger,
                                "sessions": sessions,
                            })
                        })
                        .collect();
                    json!({
                        "type": "session",
                        "message": {
                            "type": "fetch_agents_response",
                            "requestId": request_id,
                            "payload": { "entries": entries }
                        }
                    })
                }
                Err(err) => json!({
                    "type": "session",
                    "message": {
                        "type": "fetch_agents_response",
                        "requestId": request_id,
                        "payload": { "entries": [], "error": err.to_string() }
                    }
                }),
            };
            let _ = out_tx.send(resp.to_string());
        }
        "fetch_agent_timeline_request" => {
            let agent_id = message
                .get("agentId")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_owned();
            let raw_session = message.get("session").and_then(Value::as_str);
            let session_id = normalize_session_id(raw_session, &agent_id);
            let limit = message
                .get("limit")
                .and_then(Value::as_u64)
                .unwrap_or(100)
                .clamp(1, 500) as usize;

            let payload = match state.runtime.archive().list_session_history(
                &agent_id,
                Some(&session_id),
                limit,
                None,
            ) {
                Ok(rows) => {
                    let entries = history_rows_to_timeline_entries(&rows);
                    json!({
                        "agentId": agent_id,
                        "session": session_id,
                        "entries": entries,
                    })
                }
                Err(err) => json!({
                    "agentId": agent_id,
                    "session": session_id,
                    "entries": [],
                    "error": err.to_string(),
                }),
            };
            let _ = out_tx.send(
                json!({
                    "type": "session",
                    "message": {
                        "type": "fetch_agent_timeline_response",
                        "requestId": request_id,
                        "payload": payload,
                    }
                })
                .to_string(),
            );
        }
        "send_agent_message_request" => {
            let agent_id = message
                .get("agentId")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_owned();
            let text = message
                .get("text")
                .or_else(|| message.get("message"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            let raw_session = message.get("session").and_then(Value::as_str);
            let session_id = normalize_session_id(raw_session, &agent_id);
            let steer = message
                .get("steer")
                .and_then(Value::as_bool)
                .unwrap_or(false);

            if agent_id.is_empty() || text.trim().is_empty() {
                let _ = out_tx.send(
                    json!({
                        "type": "session",
                        "message": {
                            "type": "send_agent_message_response",
                            "requestId": request_id,
                            "payload": {
                                "agentId": agent_id,
                                "session": session_id,
                                "accepted": false,
                                "error": "agentId and text are required",
                            }
                        }
                    })
                    .to_string(),
                );
                return;
            }

            if let Err(err) = state.runtime.agents().get(&agent_id) {
                let _ = out_tx.send(
                    json!({
                        "type": "session",
                        "message": {
                            "type": "send_agent_message_response",
                            "requestId": request_id,
                            "payload": {
                                "agentId": agent_id,
                                "session": session_id,
                                "accepted": false,
                                "error": err.to_string(),
                            }
                        }
                    })
                    .to_string(),
                );
                return;
            }

            if steer && state.runtime.is_session_running(&agent_id, &session_id) {
                let queue_len = state
                    .runtime
                    .steer(&agent_id, &session_id, text, Vec::new());
                let _ = out_tx.send(
                    json!({
                        "type": "session",
                        "message": {
                            "type": "send_agent_message_response",
                            "requestId": request_id,
                            "payload": {
                                "agentId": agent_id,
                                "session": session_id,
                                "accepted": true,
                                "steered": true,
                                "queue_len": queue_len,
                            }
                        }
                    })
                    .to_string(),
                );
                return;
            }

            // Acknowledge acceptance BEFORE spawning the turn so clients watching `agent_stream`
            // observe `send_agent_message_response(accepted=true)` before `turn_started`.
            let _ = out_tx.send(
                json!({
                    "type": "session",
                    "message": {
                        "type": "send_agent_message_response",
                        "requestId": request_id,
                        "payload": {
                            "agentId": agent_id,
                            "session": session_id,
                            "accepted": true,
                        }
                    }
                })
                .to_string(),
            );

            let runtime = state.runtime.clone();
            tokio::spawn(async move {
                let _ = runtime
                    .run_turn(
                        TurnRequest {
                            agent_id,
                            session_id,
                            message: text,
                            images: Vec::new(),
                            model_override: None,
                        },
                        None,
                    )
                    .await;
            });
        }
        "cancel_agent_request" => {
            let agent_id = message
                .get("agentId")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_owned();
            let raw_session = message.get("session").and_then(Value::as_str);
            let session_id = normalize_session_id(raw_session, &agent_id);
            let cancelled = state.runtime.stop(&agent_id, &session_id);
            let _ = out_tx.send(
                json!({
                    "type": "session",
                    "message": {
                        "type": "cancel_agent_response",
                        "requestId": request_id,
                        "payload": {
                            "agentId": agent_id,
                            "session": session_id,
                            "cancelled": cancelled,
                        }
                    }
                })
                .to_string(),
            );
        }
        "steer_agent_request" => {
            let agent_id = message
                .get("agentId")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_owned();
            let text = message
                .get("text")
                .or_else(|| message.get("message"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            let raw_session = message.get("session").and_then(Value::as_str);
            let session_id = normalize_session_id(raw_session, &agent_id);
            if agent_id.is_empty() || text.trim().is_empty() {
                let _ = out_tx.send(
                    json!({
                        "type": "session",
                        "message": {
                            "type": "steer_agent_response",
                            "requestId": request_id,
                            "payload": {
                                "agentId": agent_id,
                                "session": session_id,
                                "queued": false,
                                "queue_len": 0,
                                "error": "agentId and text are required",
                            }
                        }
                    })
                    .to_string(),
                );
                return;
            }
            if let Err(err) = state.runtime.agents().get(&agent_id) {
                let _ = out_tx.send(
                    json!({
                        "type": "session",
                        "message": {
                            "type": "steer_agent_response",
                            "requestId": request_id,
                            "payload": {
                                "agentId": agent_id,
                                "session": session_id,
                                "queued": false,
                                "queue_len": 0,
                                "error": err.to_string(),
                            }
                        }
                    })
                    .to_string(),
                );
                return;
            }
            let queue_len = state
                .runtime
                .steer(&agent_id, &session_id, text, Vec::new());
            let _ = out_tx.send(
                json!({
                    "type": "session",
                    "message": {
                        "type": "steer_agent_response",
                        "requestId": request_id,
                        "payload": {
                            "agentId": agent_id,
                            "session": session_id,
                            "queued": queue_len > 0,
                            "queue_len": queue_len,
                        }
                    }
                })
                .to_string(),
            );
        }
        "replay_run_request" => {
            let agent_id = message
                .get("agentId")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_owned();
            let raw_session = message.get("session").and_then(Value::as_str);
            let session_id = normalize_session_id(raw_session, &agent_id);
            let (upto_seq, frames) = replay_hub.replay_snapshot(&agent_id, &session_id);
            let send_phase = |phase: &str, out_tx: &mpsc::UnboundedSender<String>| {
                let _ = out_tx.send(
                    json!({
                        "type": "session",
                        "message": {
                            "type": "run_replay",
                            "payload": {
                                "agentId": agent_id,
                                "session": session_id,
                                "phase": phase,
                                "uptoSeq": upto_seq,
                            }
                        }
                    })
                    .to_string(),
                );
            };
            send_phase("begin", &out_tx);
            for frame in frames {
                let _ = out_tx.send(
                    json!({
                        "type": "session",
                        "message": {
                            "type": "agent_stream",
                            "payload": {
                                "agentId": agent_id,
                                "session": session_id,
                                "seq": frame.seq,
                                "part": 0,
                                "replay": true,
                                "event": frame.event,
                            }
                        }
                    })
                    .to_string(),
                );
            }
            send_phase("end", &out_tx);
        }
        "set_window_acp_request" => {
            let raw_session = message.get("session").and_then(Value::as_str);
            let agent_id = message
                .get("agentId")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_owned();
            let session_id = normalize_session_id(raw_session, &agent_id);
            let requested = message
                .get("acpAgent")
                .or_else(|| message.get("agent"))
                .and_then(Value::as_str)
                .map(str::trim);
            let requested_mode = message
                .get("acpMode")
                .or_else(|| message.get("mode"))
                .and_then(Value::as_str)
                .map(|s| Some(s.to_owned()));
            let requested_model = message
                .get("acpModel")
                .or_else(|| message.get("model"))
                .and_then(Value::as_str)
                .map(|s| Some(s.to_owned()));
            let requested_device = message
                .get("acpDevice")
                .or_else(|| message.get("acp_device"))
                .map(|val| astmora_core::domain::normalize_acp_device_field(val.as_str()));

            let mut applied_acp = String::new();
            let mut applied_mode = String::new();
            let mut applied_model = String::new();
            let mut applied_acp_device: Option<String> = None;
            let mut resolved_acp_device_ready = false;
            let mut apply_error: Option<String> = None;
            if !agent_id.is_empty() {
                if let Some(raw_target) = requested {
                    let spec = if raw_target.is_empty() || raw_target.eq_ignore_ascii_case("api") {
                        "api".to_owned()
                    } else if raw_target.len() > 4 && raw_target[..4].eq_ignore_ascii_case("acp:") {
                        raw_target.to_owned()
                    } else {
                        format!("acp:{raw_target}")
                    };
                    match SessionEngine::parse(&spec) {
                        Ok(engine) => {
                            match state
                                .runtime
                                .set_session_acp_config(
                                    &agent_id,
                                    &session_id,
                                    engine,
                                    requested_mode,
                                    requested_model,
                                    requested_device,
                                )
                                .await
                            {
                                Ok(updated) => {
                                    if let SessionEngine::Acp { agent_id: acp_id } = updated.engine
                                    {
                                        applied_acp = acp_id;
                                    }
                                    applied_mode = updated.acp_mode.unwrap_or_default();
                                    applied_model = updated.acp_model.unwrap_or_default();
                                    let agent_dev = state
                                        .runtime
                                        .agents()
                                        .get(&agent_id)
                                        .ok()
                                        .and_then(|a| a.device_id);
                                    applied_acp_device =
                                        astmora_core::domain::resolve_acp_host_device(
                                            agent_dev.as_deref(),
                                            updated.target_device.as_deref(),
                                            updated.acp_device.as_deref(),
                                        );
                                    resolved_acp_device_ready = true;
                                }
                                Err(err) => apply_error = Some(err.to_string()),
                            }
                        }
                        Err(err) => apply_error = Some(err.to_string()),
                    }
                } else if let Ok(agent) = state.runtime.agents().get(&agent_id) {
                    if let Ok(sess) = state.runtime.sessions().get(&agent_id, &session_id).await {
                        if let SessionEngine::Acp { agent_id: acp_id } =
                            sess.effective_engine(&agent.engine)
                        {
                            applied_acp = acp_id;
                        }
                        applied_mode = sess.acp_mode.unwrap_or_default();
                        applied_model = sess.acp_model.unwrap_or_default();
                        applied_acp_device = astmora_core::domain::resolve_acp_host_device(
                            agent.device_id.as_deref(),
                            sess.target_device.as_deref(),
                            sess.acp_device.as_deref(),
                        );
                        resolved_acp_device_ready = true;
                    }
                }
            }

            let current_acp_device = if resolved_acp_device_ready {
                applied_acp_device
            } else if !agent_id.is_empty() {
                let agent_dev = state
                    .runtime
                    .agents()
                    .get(&agent_id)
                    .ok()
                    .and_then(|a| a.device_id);
                if let Ok(s) = state.runtime.sessions().get(&agent_id, &session_id).await {
                    astmora_core::domain::resolve_acp_host_device(
                        agent_dev.as_deref(),
                        s.target_device.as_deref(),
                        s.acp_device.as_deref(),
                    )
                } else {
                    agent_dev
                }
            } else {
                None
            };
            let available: Vec<Value> = state
                .runtime
                .list_acp_agents_for_device(current_acp_device.as_deref())
                .into_iter()
                .map(|a| {
                    json!({
                        "id": a.id,
                        "name": a.name,
                        "available": a.available,
                        "modes": a.modes,
                        "models": a.models,
                        "currentMode": a.current_mode.unwrap_or_default(),
                        "currentModel": a.current_model.unwrap_or_default(),
                    })
                })
                .collect();
            let mut payload = json!({
                "session": session_id,
                "targetDevice": current_acp_device,
                "acpDevice": current_acp_device,
                "acpAgent": applied_acp,
                "acpMode": applied_mode,
                "acpModel": applied_model,
                "available": available,
            });
            if let Some(err) = apply_error {
                payload["error"] = json!(err);
            }
            let _ = out_tx.send(
                json!({
                    "type": "session",
                    "message": {
                        "type": "set_window_acp_response",
                        "requestId": request_id,
                        "payload": payload,
                    }
                })
                .to_string(),
            );
        }
        "set_session_target_request" => {
            let raw_session = message.get("session").and_then(Value::as_str);
            let agent_id = message
                .get("agentId")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_owned();
            let session_id = normalize_session_id(raw_session, &agent_id);
            let raw_target = message
                .get("targetDevice")
                .or_else(|| message.get("target_device"))
                .and_then(Value::as_str)
                .map(str::trim);
            let resolved_target = match raw_target {
                None | Some("") => None,
                Some(s) if s.eq_ignore_ascii_case("server") => None,
                Some(s) if s.eq_ignore_ascii_case("local") => {
                    device_guard.as_ref().map(|g| g.device_id().to_owned())
                }
                Some(s) => Some(s.to_owned()),
            };
            let payload = if agent_id.is_empty() {
                json!({
                    "session": session_id,
                    "ok": false,
                    "error": "agentId is required",
                })
            } else {
                match state
                    .runtime
                    .set_session_target_device(&agent_id, &session_id, resolved_target)
                    .await
                {
                    Ok(updated) => {
                        let available = state
                            .runtime
                            .list_acp_agents_for_device(updated.target_device.as_deref());
                        json!({
                            "ok": true,
                            "agentId": agent_id,
                            "session": session_id,
                            "targetDevice": updated.target_device,
                            "availableAcpAgents": available,
                        })
                    }
                    Err(err) => json!({
                        "ok": false,
                        "agentId": agent_id,
                        "session": session_id,
                        "error": err.to_string(),
                    }),
                }
            };
            let _ = out_tx.send(
                json!({
                    "type": "session",
                    "message": {
                        "type": "set_session_target_response",
                        "requestId": request_id,
                        "payload": payload,
                    }
                })
                .to_string(),
            );
        }
        "fetch_devices_request" => {
            let payload = match state.devices.list() {
                Ok(devices) => {
                    let list: Vec<Value> = devices
                        .into_iter()
                        .filter_map(|d| serde_json::to_value(d).ok())
                        .collect();
                    json!({ "devices": list })
                }
                Err(err) => json!({ "devices": [], "error": err.to_string() }),
            };
            let _ = out_tx.send(
                json!({
                    "type": "session",
                    "message": {
                        "type": "fetch_devices_response",
                        "requestId": request_id,
                        "payload": payload,
                    }
                })
                .to_string(),
            );
        }
        _ => {}
    }
}

fn runtime_event_to_ws(event: &RuntimeEvent) -> Option<(String, Value)> {
    match event {
        RuntimeEvent::TurnStart {
            session_id,
            user_seq,
            ..
        } => Some((
            session_id.clone(),
            json!({
                "type": "turn_started",
                "session": session_id,
                "userEntryId": user_seq.to_string(),
            }),
        )),
        RuntimeEvent::ThinkingDelta { session_id, delta } => Some((
            session_id.clone(),
            json!({
                "type": "timeline",
                "item": {
                    "type": "reasoning",
                    "round": 1,
                    "text": delta,
                }
            }),
        )),
        RuntimeEvent::ContentDelta { session_id, delta } => Some((
            session_id.clone(),
            json!({
                "type": "answer_delta",
                "round": 1,
                "text": delta,
            }),
        )),
        RuntimeEvent::ToolStart {
            session_id,
            call_id,
            name,
            arguments,
        } => Some((
            session_id.clone(),
            json!({
                "type": "timeline",
                "item": {
                    "type": "tool_call",
                    "status": "running",
                    "round": 1,
                    "callId": call_id,
                    "name": name,
                    "detail": compact_tool_detail(arguments),
                    "arguments": arguments,
                }
            }),
        )),
        RuntimeEvent::ToolOutputDelta {
            session_id,
            call_id,
            name,
            stream,
            delta,
        } => Some((
            session_id.clone(),
            json!({
                "type": "tool_output_delta",
                "callId": call_id,
                "name": name,
                "stream": stream,
                "delta": delta,
            }),
        )),
        RuntimeEvent::Usage { session_id, usage } => Some((
            session_id.clone(),
            json!({
                "type": "usage",
                "usage": usage,
            }),
        )),
        RuntimeEvent::TraceSpan {
            session_id,
            trace_id,
            span_id,
            parent_span_id,
            round,
            kind,
            name,
            status,
            duration_ms,
            error_code,
            metrics,
        } => Some((
            session_id.clone(),
            json!({
                "type": "trace_span",
                "traceId": trace_id,
                "spanId": span_id,
                "parentSpanId": parent_span_id,
                "round": round,
                "kind": kind,
                "name": name,
                "status": status,
                "durationMs": duration_ms,
                "errorCode": error_code,
                "metrics": metrics,
            }),
        )),
        RuntimeEvent::SteerQueued {
            session_id,
            message,
            pending_count,
        } => Some((
            session_id.clone(),
            json!({
                "type": "steer_queued",
                "session": session_id,
                "message": message,
                "pendingCount": pending_count,
            }),
        )),
        RuntimeEvent::SteerApplied {
            session_id,
            user_seq,
            message,
        } => Some((
            session_id.clone(),
            json!({
                "type": "steer_applied",
                "session": session_id,
                "userEntryId": user_seq.to_string(),
                "message": message,
            }),
        )),
        RuntimeEvent::LoopWarning {
            session_id,
            reason,
            repeat_count,
            circuit_broken,
        } => Some((
            session_id.clone(),
            json!({
                "type": "loop_warning",
                "session": session_id,
                "reason": reason,
                "repeatCount": repeat_count,
                "circuitBroken": circuit_broken,
            }),
        )),
        RuntimeEvent::ToolResult {
            session_id,
            call_id,
            name,
            ok,
            output,
            ..
        } => Some((
            session_id.clone(),
            json!({
                "type": "timeline",
                "item": {
                    "type": "tool_call",
                    "status": if *ok { "completed" } else { "failed" },
                    "callId": call_id,
                    "name": name,
                    "detail": "",
                    "output": output,
                }
            }),
        )),
        RuntimeEvent::CompactCompleted {
            target_session_id,
            ok: true,
            ..
        } => Some((
            target_session_id.clone(),
            json!({
                "type": "timeline",
                "item": {
                    "type": "compaction",
                    "text": "中枢已在后台完成非阻塞上下文整理与摘要归档",
                }
            }),
        )),
        RuntimeEvent::Done {
            session_id,
            assistant_seq,
            content,
            ..
        } => Some((
            session_id.clone(),
            json!({
                "type": "turn_completed",
                "session": session_id,
                "assistantEntryId": assistant_seq.map(|s| s.to_string()).unwrap_or_default(),
                "content": content,
            }),
        )),
        RuntimeEvent::Error {
            session_id,
            message,
        } => {
            if message.to_ascii_lowercase().contains("cancel") {
                Some((
                    session_id.clone(),
                    json!({
                        "type": "turn_canceled",
                        "session": session_id,
                    }),
                ))
            } else {
                Some((
                    session_id.clone(),
                    json!({
                        "type": "turn_failed",
                        "session": session_id,
                        "error": message,
                    }),
                ))
            }
        }
        _ => None,
    }
}

fn compact_tool_detail(arguments: &Value) -> String {
    if let Some(command) = arguments
        .get("command")
        .and_then(Value::as_str)
        .map(|s| s.split_whitespace().collect::<Vec<_>>().join(" "))
        .filter(|s| !s.is_empty())
    {
        return command.chars().take(120).collect();
    }
    if let Some(path) = arguments
        .get("path")
        .or_else(|| arguments.get("file_path"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return path.to_owned();
    }
    if let Some(action) = arguments.get("action").and_then(Value::as_str) {
        return action.to_owned();
    }
    if let Some(goal) = arguments.get("goal").and_then(Value::as_str) {
        return goal.chars().take(80).collect();
    }
    if let Some(to) = arguments.get("to").and_then(Value::as_str) {
        return format!("-> {to}");
    }
    let raw = arguments.to_string();
    if raw == "{}" {
        String::new()
    } else {
        raw.chars().take(120).collect()
    }
}

fn history_rows_to_timeline_entries(rows: &[crate::domain::HistoryRow]) -> Vec<Value> {
    let mut call_args: HashMap<String, Value> = HashMap::new();
    for row in rows {
        for tc in &row.tool_calls {
            call_args.insert(tc.id.clone(), tc.arguments.clone());
        }
    }

    let mut out = Vec::new();
    for row in rows {
        let at = row.created_at.to_rfc3339();
        match row.role.as_str() {
            "user" => {
                let mut item = json!({
                    "id": row.seq.to_string(),
                    "type": "user_message",
                    "text": row.content,
                    "at": at,
                });
                if let Some(origin) = row.origin.as_deref() {
                    item["origin"] = json!(origin);
                }
                out.push(item);
            }
            "assistant" => {
                if !row.content.trim().is_empty() {
                    let mut item = json!({
                        "id": row.seq.to_string(),
                        "type": "assistant_message",
                        "text": row.content,
                        "at": at,
                    });
                    if let Some(origin) = row.origin.as_deref() {
                        item["origin"] = json!(origin);
                    }
                    out.push(item);
                }
            }
            "tool" => {
                let name = row.tool_name.as_deref().unwrap_or("tool");
                let args = row
                    .tool_call_id
                    .as_deref()
                    .and_then(|cid| call_args.get(cid))
                    .cloned()
                    .unwrap_or_else(|| json!({}));
                let ok = serde_json::from_str::<Value>(&row.content)
                    .ok()
                    .and_then(|v| v.get("ok").and_then(Value::as_bool))
                    .unwrap_or(true);
                out.push(json!({
                    "id": row.tool_call_id.clone().unwrap_or_else(|| row.seq.to_string()),
                    "type": "tool_call",
                    "name": name,
                    "detail": row.tool_path.clone().unwrap_or_else(|| compact_tool_detail(&args)),
                    "arguments": args,
                    "output": row.content,
                    "status": if ok { "completed" } else { "failed" },
                    "at": at,
                }));
            }
            _ => {}
        }
    }
    let _ = MAIN_SESSION_ID;
    out
}

fn parse_mcp_query(raw: Option<&str>) -> McpBridgeContext {
    McpBridgeContext::from_query_str(raw)
}

#[cfg(test)]
mod tests {
    use std::{path::PathBuf, sync::Arc, time::Duration};

    use async_trait::async_trait;
    use tempfile::tempdir;
    use tokio::sync::watch;

    use super::{
        annotate_sessions_with_live_status, runtime_event_to_ws, RunReplayHub, REPLAY_MAX_FRAMES,
    };
    use crate::{
        capability::CapabilityRegistry,
        domain::{
            AgentStore, ArchiveStore, DataPaths, HotSession, HubTaskStore, SessionStore,
            HUB_AGENT_ID, MAIN_SESSION_ID,
        },
        llm::{AcpRuntime, CompletionRequest, CompletionResponse, EventSink, LlmClient, LlmError},
        memory::MemoryStore,
        runtime::{CompactPolicy, Runtime, RuntimeEvent, TurnRequest},
    };
    use astmora_core::llm::TokenUsage;
    use serde_json::json;

    struct BlockingLlm;

    #[async_trait]
    impl LlmClient for BlockingLlm {
        async fn complete(
            &self,
            req: CompletionRequest,
            _events: Option<EventSink>,
            _cancel: Option<&mut watch::Receiver<bool>>,
        ) -> Result<CompletionResponse, LlmError> {
            tokio::time::sleep(Duration::from_secs(30)).await;
            Ok(CompletionResponse {
                id: "blocking".into(),
                model: req.model,
                provider_id: "mock".into(),
                content: "done".into(),
                ..Default::default()
            })
        }
    }

    fn build_runtime(dir: &std::path::Path) -> Runtime {
        let paths = DataPaths::from_data_dir(dir.join(".data"));
        let agents = AgentStore::new(paths.clone());
        agents.ensure_hub_bootstrapped().unwrap();
        let sessions = SessionStore::new(paths.clone());
        let archive = ArchiveStore::open(paths.db_path()).unwrap();
        let memory = MemoryStore::open(paths.clone()).unwrap();
        let tasks = HubTaskStore::open(paths.clone()).unwrap();
        let caps =
            CapabilityRegistry::discover(&PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(".."));
        Runtime::with_custom_client(
            Arc::new(BlockingLlm),
            AcpRuntime::default(),
            "mock",
            agents,
            sessions,
            archive,
            memory,
            tasks,
            caps,
            CompactPolicy::default(),
            dir,
        )
    }

    #[test]
    fn maps_streaming_usage_steer_and_loop_events_to_ws_frames() {
        let (sid, delta) = runtime_event_to_ws(&RuntimeEvent::ToolOutputDelta {
            session_id: "main".into(),
            call_id: "call-1".into(),
            name: "bash".into(),
            stream: "stdout".into(),
            delta: "line1\n".into(),
        })
        .unwrap();
        assert_eq!(sid, "main");
        assert_eq!(delta["type"], "tool_output_delta");
        assert_eq!(delta["callId"], "call-1");
        assert_eq!(delta["delta"], "line1\n");

        let (_, usage) = runtime_event_to_ws(&RuntimeEvent::Usage {
            session_id: "main".into(),
            usage: TokenUsage {
                prompt_tokens: 100,
                completion_tokens: 20,
                total_tokens: 120,
                cached_tokens: Some(40),
                reasoning_tokens: Some(5),
            },
        })
        .unwrap();
        assert_eq!(usage["type"], "usage");
        assert_eq!(usage["usage"]["total_tokens"], 120);

        let (_, sq) = runtime_event_to_ws(&RuntimeEvent::SteerQueued {
            session_id: "main".into(),
            message: "focus on tests".into(),
            pending_count: 1,
        })
        .unwrap();
        assert_eq!(sq["type"], "steer_queued");
        assert_eq!(sq["pendingCount"], 1);

        let (_, sa) = runtime_event_to_ws(&RuntimeEvent::SteerApplied {
            session_id: "main".into(),
            user_seq: 9,
            message: "focus on tests".into(),
        })
        .unwrap();
        assert_eq!(sa["type"], "steer_applied");
        assert_eq!(sa["userEntryId"], "9");

        let (_, lw) = runtime_event_to_ws(&RuntimeEvent::LoopWarning {
            session_id: "main".into(),
            reason: "repeated call".into(),
            repeat_count: 3,
            circuit_broken: true,
        })
        .unwrap();
        assert_eq!(lw["type"], "loop_warning");
        assert_eq!(lw["circuitBroken"], true);

        let (_, ts) = runtime_event_to_ws(&RuntimeEvent::TraceSpan {
            session_id: "main".into(),
            trace_id: "tr_1".into(),
            span_id: "sp_1".into(),
            parent_span_id: Some("sp_root".into()),
            round: 0,
            kind: "tool_exec".into(),
            name: "edit".into(),
            status: "error".into(),
            duration_ms: 15,
            error_code: Some("edit_not_found".into()),
            metrics: serde_json::json!({ "output_bytes": 120 }),
        })
        .unwrap();
        assert_eq!(ts["type"], "trace_span");
        assert_eq!(ts["errorCode"], "edit_not_found");
    }

    #[tokio::test]
    async fn replay_hub_records_turn_with_monotonic_seq_and_resets_on_new_turn() {
        let dir = tempdir().unwrap();
        let runtime = build_runtime(dir.path());
        let hub = RunReplayHub::new(runtime.clone());

        hub.record_event(
            "agent-1",
            &RuntimeEvent::TurnStart {
                agent_id: "agent-1".into(),
                session_id: "main".into(),
                user_seq: 7,
            },
        );
        hub.record_event(
            "agent-1",
            &RuntimeEvent::ThinkingDelta {
                session_id: "main".into(),
                delta: "thinking".into(),
            },
        );
        hub.record_event(
            "agent-1",
            &RuntimeEvent::ToolStart {
                session_id: "main".into(),
                call_id: "call-1".into(),
                name: "bash".into(),
                arguments: json!({ "command": "ls" }),
            },
        );
        hub.record_event(
            "agent-1",
            &RuntimeEvent::ToolOutputDelta {
                session_id: "main".into(),
                call_id: "call-1".into(),
                name: "bash".into(),
                stream: "stdout".into(),
                delta: "line1\n".into(),
            },
        );
        hub.record_event(
            "agent-1",
            &RuntimeEvent::ContentDelta {
                session_id: "main".into(),
                delta: "hello ".into(),
            },
        );

        let (upto, frames) = hub.replay_snapshot("agent-1", "main");
        assert_eq!(upto, 5);
        assert_eq!(frames.len(), 5);
        assert_eq!(frames[0].seq, 1);
        assert_eq!(frames[0].event["type"], "turn_started");
        assert_eq!(frames[1].event["item"]["type"], "reasoning");
        assert_eq!(frames[2].event["item"]["type"], "tool_call");
        assert_eq!(frames[3].event["type"], "tool_output_delta");
        assert_eq!(frames[4].event["type"], "answer_delta");
        assert_eq!(frames[4].event["text"], "hello ");
        let seqs: Vec<u64> = frames.iter().map(|f| f.seq).collect();
        assert_eq!(seqs, vec![1, 2, 3, 4, 5]);

        // A finished turn stays replayable inside the grace window, then expires.
        hub.record_event(
            "agent-1",
            &RuntimeEvent::Done {
                agent_id: "agent-1".into(),
                session_id: "main".into(),
                assistant_seq: Some(9),
                content: "hello world".into(),
            },
        );
        let (upto_done, frames_done) = hub.replay_snapshot("agent-1", "main");
        assert_eq!(upto_done, 6);
        assert_eq!(frames_done.last().unwrap().event["type"], "turn_completed");
        let finished_at = hub.finished_at("agent-1", "main").expect("finished_at");
        let (stale_upto, stale_frames) = hub.replay_snapshot_at(
            "agent-1",
            "main",
            finished_at + super::REPLAY_DONE_GRACE + std::time::Duration::from_secs(1),
        );
        assert_eq!(stale_upto, 0);
        assert!(stale_frames.is_empty());

        // A new turn clears old frames but keeps `seq` strictly monotonic.
        hub.record_event(
            "agent-1",
            &RuntimeEvent::TurnStart {
                agent_id: "agent-1".into(),
                session_id: "main".into(),
                user_seq: 8,
            },
        );
        let (upto_next, frames_next) = hub.replay_snapshot("agent-1", "main");
        assert_eq!(upto_next, 7);
        assert_eq!(frames_next.len(), 1);
        assert_eq!(frames_next[0].seq, 7);

        // Bounded buffer: oldest frames are evicted beyond REPLAY_MAX_FRAMES.
        for _ in 0..(REPLAY_MAX_FRAMES + 10) {
            hub.record_event(
                "agent-1",
                &RuntimeEvent::ContentDelta {
                    session_id: "main".into(),
                    delta: "x".into(),
                },
            );
        }
        let (_, bounded) = hub.replay_snapshot("agent-1", "main");
        assert_eq!(bounded.len(), REPLAY_MAX_FRAMES);
        assert_eq!(
            bounded.last().unwrap().seq,
            7 + REPLAY_MAX_FRAMES as u64 + 10
        );
        // The opening frame survives the eviction so a reloaded page keeps the user entry id.
        assert_eq!(bounded[0].seq, 7);
        assert_eq!(bounded[0].event["type"], "turn_started");
        assert_eq!(
            bounded[1].seq,
            bounded.last().unwrap().seq - REPLAY_MAX_FRAMES as u64 + 2
        );

        // Live broadcast carries the same global seq as the replay buffer.
        let mut rx = hub.subscribe();
        hub.record_event(
            "agent-1",
            &RuntimeEvent::ContentDelta {
                session_id: "main".into(),
                delta: "tail".into(),
            },
        );
        let live = rx.recv().await.unwrap();
        let (_, after) = hub.replay_snapshot("agent-1", "main");
        assert_eq!(live.seq, after.last().unwrap().seq);
        assert_eq!(live.session_id, "main");
        assert_eq!(live.agent_id, "agent-1");
    }

    #[tokio::test]
    async fn annotate_sessions_marks_only_live_active_session_as_running() {
        let dir = tempdir().unwrap();
        let runtime = build_runtime(dir.path());
        let sessions = runtime.sessions();
        sessions.load_or_create_main(HUB_AGENT_ID).await.unwrap();
        for sid in ["idlesession", "closedsession"] {
            let mut extra = HotSession::new_main(HUB_AGENT_ID);
            extra.id = sid.to_owned();
            sessions.create(&extra).await.unwrap();
        }
        sessions
            .mark_closed(HUB_AGENT_ID, "closedsession")
            .await
            .unwrap();

        let turn_runtime = runtime.clone();
        tokio::spawn(async move {
            let _ = turn_runtime
                .run_turn(
                    TurnRequest {
                        agent_id: HUB_AGENT_ID.to_owned(),
                        session_id: MAIN_SESSION_ID.to_owned(),
                        message: "hi".into(),
                        images: Vec::new(),
                        model_override: None,
                    },
                    None,
                )
                .await;
        });
        for _ in 0..200 {
            if runtime.is_session_active(HUB_AGENT_ID, MAIN_SESSION_ID) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(runtime.is_session_active(HUB_AGENT_ID, MAIN_SESSION_ID));

        let summaries = sessions.list(HUB_AGENT_ID).unwrap();
        let values = annotate_sessions_with_live_status(&runtime, HUB_AGENT_ID, &summaries);
        let status_of = |id: &str| -> String {
            values
                .iter()
                .find(|v| v["id"] == json!(id))
                .map(|v| v["status"].as_str().unwrap_or_default().to_owned())
                .unwrap_or_default()
        };
        assert_eq!(status_of(MAIN_SESSION_ID), "running");
        assert_eq!(status_of("idlesession"), "active");
        assert_eq!(status_of("closedsession"), "closed");
    }
}
