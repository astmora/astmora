//! Browser Web Remote Control gateway & WebRTC P2P signaling for Astmora Hub (`/remote` + `/api/v1/web-remote/*`).
//!
//! Primary path (WebRTC P2P):
//! 1. Browser opens `https://<hub>/remote`, submits an invite code (`RC1-...` or `RCP-...`) to
//!    `POST /api/v1/web-remote/connect`.
//! 2. Hub validates the invite code, locates the online host, signs a short-lived
//!    `SignedControlTicket`, and returns a bearer `session_token` + `webrtc_supported` + `ice_servers`.
//! 3. Browser opens `WS /api/v1/web-remote/sessions/{id}/signal` and exchanges WebRTC SDP Offer/Answer
//!    and ICE candidates with the source PC (Hub forwards Offer/Candidates to Host over `bell_hub`,
//!    and Host sends Answer/Candidates back via signed `POST /api/v1/control/webrtc/signal`).
//! 4. Once ICE+DTLS+SCTP succeed, all video/audio/input flows directly Browser <-> Source PC P2P
//!    with zero Hub media bandwidth.
//!
//! Automatic fallback path (Hub WebSocket -> `iroh` QUIC):
//! If the source PC is an older build without `webrtc_v1`, or strict Symmetric NAT / firewall blocks
//! UDP hole-punching, the browser automatically falls back to `WS /api/v1/web-remote/sessions/{id}/stream`,
//! where Hub's lazy `iroh::Endpoint` dials `/astmora/control/1` with the signed ticket and bridges
//! H.264/JPEG/Audio/Input frames verbatim.

use std::{
    collections::{HashMap, VecDeque},
    sync::{
        atomic::{AtomicU64, AtomicUsize, Ordering},
        Arc, Mutex as StdMutex, RwLock,
    },
    time::{Duration, Instant},
};

use astmora_control::{
    open_remote_control_stream_with_auth, recv_raw_stream_packet, send_stream_command,
    ControlRpcRequest, ControlStreamStart, RawControlStreamPacket,
};
use astmora_mesh::proto::{
    sign_control_ticket, ControlInviteKind, ControlTicketPayload, ControlWebRtcSignalRequest,
    HubBellEvent, NodeAddrResponse, SignedControlTicket,
};
use axum::{
    extract::{
        ws::{Message, WebSocket, WebSocketUpgrade},
        Path, Query, Request, State,
    },
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use futures::{SinkExt, StreamExt};
use iroh::{
    address_lookup::memory::MemoryLookup,
    endpoint::presets,
    Endpoint, EndpointAddr, RelayConfig, RelayMap, RelayMode, RelayUrl, TransportAddr,
};
use iroh_base::{EndpointId, SecretKey};
use rand::RngCore;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::sync::{mpsc, watch, Mutex, Notify};
use tracing::{debug, info};

use crate::{
    auth::{
        authenticate_device_signature, authenticate_session, constant_time_eq_secret,
        extract_bearer_token,
    },
    http::{parse_json, path_and_query_from_req, ApiError, AppState, ClientIp},
};

const ALPN_CONTROL: &[u8] = b"/astmora/control/1";
const CONTROL_TICKET_HANDSHAKE_TTL_SECS: i64 = 180;
const WEB_REMOTE_SESSION_TTL_HOURS: i64 = 12;
const MAX_WEB_REMOTE_SESSIONS: usize = 2048;
const WS_PING_INTERVAL: Duration = Duration::from_secs(15);
const WS_SEND_TIMEOUT: Duration = Duration::from_secs(20);
const DEFAULT_MAX_RELAY_STREAMS: usize = 32;

const ALLOWED_WEB_REMOTE_RPC_ACTIONS: &[&str] = &[
    "device.info",
    "desktop.status",
    "desktop.control",
    "display.virtual.status",
    "display.virtual.apply",
    "screen.capture",
    "input.action",
    "clipboard.get",
    "clipboard.set",
];

const DEFAULT_ICE_SERVERS: &[&str] = &[
    "stun:stun.miwifi.com:3478",
    "stun:stun.qq.com:3478",
    "stun:stun.l.google.com:19302",
];

#[derive(Clone)]
pub struct WebRemoteConfig {
    pub enabled: bool,
    pub require_auth: bool,
    pub max_relay_streams: usize,
    pub ice_servers: Vec<String>,
}

impl WebRemoteConfig {
    pub fn from_env() -> Self {
        let enabled = std::env::var("ASTMORA_HUB_WEB_REMOTE_ENABLED")
            .ok()
            .map(|s| !matches!(s.trim().to_ascii_lowercase().as_str(), "0" | "false" | "off" | "no"))
            .unwrap_or(true);
        let require_auth = std::env::var("ASTMORA_HUB_WEB_REMOTE_REQUIRE_AUTH")
            .ok()
            .map(|s| matches!(s.trim().to_ascii_lowercase().as_str(), "1" | "true" | "yes" | "on"))
            .unwrap_or(false);
        let max_relay_streams = std::env::var("ASTMORA_HUB_WEB_REMOTE_MAX_RELAY_STREAMS")
            .ok()
            .and_then(|s| s.trim().parse::<usize>().ok())
            .map(|v| v.clamp(1, 512))
            .unwrap_or(DEFAULT_MAX_RELAY_STREAMS);
        let ice_servers = std::env::var("ASTMORA_HUB_WEBRTC_ICE_SERVERS")
            .ok()
            .map(|raw| {
                raw.split(',')
                    .map(|s| s.trim().to_owned())
                    .filter(|s| !s.is_empty())
                    .collect::<Vec<_>>()
            })
            .filter(|v| !v.is_empty())
            .unwrap_or_else(|| DEFAULT_ICE_SERVERS.iter().map(|s| (*s).to_owned()).collect());
        Self {
            enabled,
            require_auth,
            max_relay_streams,
            ice_servers,
        }
    }
}

#[derive(Clone)]
struct ActiveWebRemoteSession {
    session_id: String,
    session_token: String,
    host_node_id: String,
    host_name: String,
    host_os: String,
    host_addr: NodeAddrResponse,
    ticket: SignedControlTicket,
    expires_at: DateTime<Utc>,
    cancel_tx: watch::Sender<bool>,
    signal_tx: Arc<StdMutex<Option<mpsc::Sender<Value>>>>,
}

#[derive(Clone)]
pub struct WebRemoteGateway {
    config: WebRemoteConfig,
    gateway_key: SecretKey,
    gateway_node_id: String,
    relay_url: String,
    sessions: Arc<RwLock<HashMap<String, ActiveWebRemoteSession>>>,
    iroh_endpoint: Arc<Mutex<Option<Endpoint>>>,
    active_relay_streams: Arc<AtomicUsize>,
}

impl WebRemoteGateway {
    pub fn new(config: WebRemoteConfig, gateway_key: SecretKey, relay_url: String) -> Self {
        let gateway_node_id = gateway_key.public().to_string();
        Self {
            config,
            gateway_key,
            gateway_node_id,
            relay_url,
            sessions: Arc::new(RwLock::new(HashMap::new())),
            iroh_endpoint: Arc::new(Mutex::new(None)),
            active_relay_streams: Arc::new(AtomicUsize::new(0)),
        }
    }

    pub fn enabled(&self) -> bool {
        self.config.enabled
    }

    pub fn require_auth(&self) -> bool {
        self.config.require_auth
    }

    pub fn ice_servers(&self) -> &[String] {
        &self.config.ice_servers
    }

    pub fn gateway_node_id(&self) -> &str {
        &self.gateway_node_id
    }

    fn prune_expired(&self, map: &mut HashMap<String, ActiveWebRemoteSession>, now: DateTime<Utc>) {
        map.retain(|_, s| s.expires_at > now);
    }

    fn insert_session(&self, session: ActiveWebRemoteSession) {
        let now = Utc::now();
        let mut guard = self.sessions.write().unwrap_or_else(|e| e.into_inner());
        self.prune_expired(&mut guard, now);
        while guard.len() >= MAX_WEB_REMOTE_SESSIONS {
            if let Some(oldest_key) = guard
                .iter()
                .min_by_key(|(_, s)| s.expires_at)
                .map(|(k, _)| k.clone())
            {
                if let Some(evicted) = guard.remove(&oldest_key) {
                    let _ = evicted.cancel_tx.send(true);
                }
            } else {
                break;
            }
        }
        guard.insert(session.session_id.clone(), session);
    }

    fn get_authorized_session(
        &self,
        session_id: &str,
        token: &str,
    ) -> Result<ActiveWebRemoteSession, ApiError> {
        let guard = self.sessions.read().unwrap_or_else(|e| e.into_inner());
        let Some(sess) = guard.get(session_id.trim()) else {
            return Err(ApiError::new(
                StatusCode::NOT_FOUND,
                "Web 远控会话不存在或已断开，请重新输入邀请码",
            ));
        };
        if !constant_time_eq_secret(&sess.session_token, token.trim()) {
            return Err(ApiError::new(
                StatusCode::UNAUTHORIZED,
                "Web 远控会话凭据无效",
            ));
        }
        if sess.expires_at <= Utc::now() {
            return Err(ApiError::new(
                StatusCode::UNAUTHORIZED,
                "Web 远控会话已过期，请重新输入邀请码",
            ));
        }
        Ok(sess.clone())
    }

    fn get_session_by_id(&self, session_id: &str) -> Option<ActiveWebRemoteSession> {
        let guard = self.sessions.read().unwrap_or_else(|e| e.into_inner());
        guard.get(session_id.trim()).cloned()
    }

    /// Cancels and removes a Web Remote session (invoked on host revoke, permanent code refresh,
    /// admin revoke, or explicit browser disconnect).
    pub fn revoke_session(&self, session_id: &str, reason: &str) {
        let removed = {
            let mut guard = self.sessions.write().unwrap_or_else(|e| e.into_inner());
            guard.remove(session_id.trim())
        };
        if let Some(sess) = removed {
            if let Ok(mut slot) = sess.signal_tx.lock() {
                if let Some(tx) = slot.take() {
                    let _ = tx.try_send(json!({
                        "type": "revoked",
                        "session_id": sess.session_id,
                        "reason": reason,
                    }));
                }
            }
            let _ = sess.cancel_tx.send(true);
        }
    }

    async fn get_or_init_endpoint(&self) -> Result<Endpoint, String> {
        let mut guard = self.iroh_endpoint.lock().await;
        if let Some(ep) = guard.as_ref() {
            return Ok(ep.clone());
        }
        let relay_url: RelayUrl = self
            .relay_url
            .parse()
            .map_err(|e| format!("invalid hub relay_url: {e}"))?;
        let relay_map = RelayMap::from_iter([RelayConfig::new(relay_url, None)]);
        let ep = Endpoint::builder(presets::Minimal)
            .secret_key(self.gateway_key.clone())
            .relay_mode(RelayMode::Custom(relay_map))
            .address_lookup(MemoryLookup::new())
            .alpns(vec![ALPN_CONTROL.to_vec()])
            .bind()
            .await
            .map_err(|e| format!("启动 Hub Web 远控中继端点失败：{e:#}"))?;
        *guard = Some(ep.clone());
        info!(gateway_node_id = %self.gateway_node_id, "initialized Hub Web Remote fallback iroh endpoint");
        Ok(ep)
    }

    async fn open_fallback_control_stream(
        &self,
        session: &ActiveWebRemoteSession,
    ) -> Result<(iroh::endpoint::SendStream, iroh::endpoint::RecvStream), String> {
        let ep = self.get_or_init_endpoint().await?;
        let peer: EndpointId = session
            .host_node_id
            .parse()
            .map_err(|e| format!("目标主机 node_id 无效：{e}"))?;

        let mut addrs: Vec<TransportAddr> = Vec::new();
        if let Ok(ru) = session.host_addr.relay_url.parse::<RelayUrl>() {
            if ru.as_str().trim_end_matches('/') != self.relay_url.trim_end_matches('/') {
                ep.insert_relay(ru.clone(), Arc::new(RelayConfig::new(ru.clone(), None)))
                    .await;
            }
            addrs.push(TransportAddr::Relay(ru));
        } else if let Ok(ru) = self.relay_url.parse::<RelayUrl>() {
            addrs.push(TransportAddr::Relay(ru));
        }
        for sa in &session.host_addr.direct_addrs {
            addrs.push(TransportAddr::Ip(*sa));
        }
        if addrs.is_empty() {
            return Err("目标主机当前没有可用的传输地址".into());
        }
        let endpoint_addr = EndpointAddr::from_parts(peer, addrs);
        let conn = tokio::time::timeout(
            Duration::from_secs(12),
            ep.connect(endpoint_addr, ALPN_CONTROL),
        )
        .await
        .map_err(|_| "连接目标主机超时".to_owned())?
        .map_err(|e| format!("连接目标主机失败：{e:#}"))?;

        let (send, recv) = tokio::time::timeout(Duration::from_secs(8), conn.open_bi())
            .await
            .map_err(|_| "打开目标主机远控流超时".to_owned())?
            .map_err(|e| format!("打开目标主机远控流失败：{e:#}"))?;
        Ok((send, recv))
    }

    pub async fn shutdown(&self) {
        {
            let mut guard = self.sessions.write().unwrap_or_else(|e| e.into_inner());
            for (_, sess) in guard.drain() {
                let _ = sess.cancel_tx.send(true);
            }
        }
        let ep = { self.iroh_endpoint.lock().await.take() };
        if let Some(ep) = ep {
            ep.close().await;
        }
    }
}

fn generate_session_token() -> String {
    let mut bytes = [0u8; 32];
    rand::rngs::OsRng.fill_bytes(&mut bytes);
    let mut out = String::with_capacity(64);
    for b in bytes {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

fn extract_web_remote_token(headers: &HeaderMap, query_token: Option<&str>) -> Option<String> {
    if let Some(t) = query_token.map(str::trim).filter(|s| !s.is_empty()) {
        return Some(t.to_owned());
    }
    if let Some(t) = headers
        .get("x-web-remote-token")
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return Some(t.to_owned());
    }
    extract_bearer_token(headers)
}

fn format_browser_controller_name(headers: &HeaderMap, client_ip: &str) -> String {
    let ua = headers
        .get("user-agent")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    let browser = if ua.contains("Edg/") {
        "Edge"
    } else if ua.contains("Chrome/") && !ua.contains("Edg/") {
        "Chrome"
    } else if ua.contains("Firefox/") {
        "Firefox"
    } else if ua.contains("Safari/") && !ua.contains("Chrome/") {
        "Safari"
    } else {
        "Web"
    };
    let clean_ip = client_ip.trim();
    if clean_ip.is_empty() || clean_ip == "unknown" {
        format!("Web 浏览器 ({browser})")
    } else {
        format!("Web 浏览器 · {browser} ({clean_ip})")
    }
}

// ============================================================================
// HTTP & WebSocket Handlers
// ============================================================================

#[derive(Debug, Serialize)]
pub struct WebRemotePublicConfig {
    pub enabled: bool,
    pub require_auth: bool,
    pub ice_servers: Vec<String>,
    pub web_remote_url: String,
}

/// `GET /api/v1/web-remote/config`
pub async fn get_web_remote_config(
    State(state): State<AppState>,
) -> Json<WebRemotePublicConfig> {
    Json(WebRemotePublicConfig {
        enabled: state.web_remote.enabled(),
        require_auth: state.web_remote.require_auth(),
        ice_servers: state.web_remote.ice_servers().to_vec(),
        web_remote_url: format!("{}/remote", state.public_hub_url.trim_end_matches('/')),
    })
}

#[derive(Debug, Deserialize)]
pub struct WebRemoteConnectRequest {
    pub code: String,
}

#[derive(Debug, Serialize)]
pub struct WebRemoteConnectResponse {
    pub session_id: String,
    pub session_token: String,
    pub host_node_id: String,
    pub host_name: String,
    pub host_os: String,
    pub host_arch: String,
    pub invite_kind: ControlInviteKind,
    pub webrtc_supported: bool,
    pub ice_servers: Vec<String>,
    pub expires_at: String,
}

/// `POST /api/v1/web-remote/connect`
/// Redeems a standalone remote control invite code (`RC1-...` or `RCP-...`) from any browser.
pub async fn web_remote_connect(
    State(state): State<AppState>,
    ClientIp(client_ip): ClientIp,
    headers: HeaderMap,
    Json(body): Json<WebRemoteConnectRequest>,
) -> Result<Json<WebRemoteConnectResponse>, ApiError> {
    if !state.web_remote.enabled() {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "当前 Hub 已关闭 Web 浏览器远控入口",
        ));
    }
    if state.web_remote.require_auth() {
        let _acc = authenticate_session(state.store.as_ref(), &headers).await?;
    }

    let code = body.code.trim();
    if code.is_empty() || code.len() > 128 {
        return Err(ApiError::new(StatusCode::BAD_REQUEST, "请输入有效的远控邀请码"));
    }

    state
        .invite_rate_limiter
        .check("web_remote_connect", &client_ip)?;

    let now = Utc::now();
    let mut gateway_dev = state
        .store
        .ensure_web_gateway_device(state.web_remote.gateway_node_id(), now)
        .await?;
    gateway_dev.name = format_browser_controller_name(&headers, &client_ip);

    let res = match state
        .store
        .redeem_control_invite(code, &gateway_dev, now)
        .await
    {
        Ok(r) => {
            state
                .invite_rate_limiter
                .clear("web_remote_connect", &client_ip);
            r
        }
        Err(err) => {
            state
                .invite_rate_limiter
                .record_failure("web_remote_connect", &client_ip);
            return Err(err.into());
        }
    };

    if let Some(new_ver) = res.rotated_new_version {
        state.bell_hub.notify_node(
            &res.host_device.node_id,
            HubBellEvent::ControlInviteRotated {
                kind: ControlInviteKind::OneTime,
                version: new_ver,
                reason: "consumed".into(),
            },
        );
    }

    let payload = ControlTicketPayload {
        session_id: res.session.session_id.clone(),
        host_node_id: res.host_device.node_id.clone(),
        controller_node_id: gateway_dev.node_id.clone(),
        controller_name: gateway_dev.name.clone(),
        invite_id: res.invite_id.clone(),
        invite_kind: res.invite_kind,
        invite_version: res.invite_version,
        issued_at: now.timestamp(),
        expires_at: (now + ChronoDuration::seconds(CONTROL_TICKET_HANDSHAKE_TTL_SECS)).timestamp(),
    };
    let ticket = sign_control_ticket(&state.signing_key, payload);

    let host_addr = NodeAddrResponse {
        node_id: res.host_endpoint.node_id,
        relay_url: res.host_endpoint.relay_url,
        direct_addrs: res.host_endpoint.direct_addrs,
        updated_at: res.host_endpoint.updated_at.to_rfc3339(),
        expires_at: res.host_endpoint.expires_at.to_rfc3339(),
    };

    let host_has_webrtc = res
        .host_device
        .capabilities
        .extra
        .get("webrtc_v1")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let host_bell_online = state.bell_hub.has_active_node(&res.host_device.node_id);
    let webrtc_supported = host_has_webrtc && host_bell_online;

    let session_token = generate_session_token();
    let expires_at = now + ChronoDuration::hours(WEB_REMOTE_SESSION_TTL_HOURS);
    let (cancel_tx, _) = watch::channel(false);

    let session_id = res.session.session_id.clone();
    let host_node_id = res.host_device.node_id.clone();
    let host_name = res.host_device.name.clone();
    let host_os = res.host_device.os.clone();
    let host_arch = res.host_device.arch.clone();

    state.web_remote.insert_session(ActiveWebRemoteSession {
        session_id: session_id.clone(),
        session_token: session_token.clone(),
        host_node_id: host_node_id.clone(),
        host_name: host_name.clone(),
        host_os: host_os.clone(),
        host_addr,
        ticket,
        expires_at,
        cancel_tx,
        signal_tx: Arc::new(StdMutex::new(None)),
    });

    Ok(Json(WebRemoteConnectResponse {
        session_id,
        session_token,
        host_node_id,
        host_name,
        host_os,
        host_arch,
        invite_kind: res.invite_kind,
        webrtc_supported,
        ice_servers: state.web_remote.ice_servers().to_vec(),
        expires_at: expires_at.to_rfc3339(),
    }))
}

#[derive(Debug, Default, Deserialize)]
pub struct WebRemoteTokenQuery {
    #[serde(default)]
    pub token: Option<String>,
}

/// `GET /api/v1/web-remote/sessions/{session_id}/signal` (WebSocket)
/// Pure signaling relay (SDP Offer/Answer + ICE candidates) between browser and source PC
/// to establish a direct WebRTC P2P DataChannel.
pub async fn web_remote_signal_ws(
    State(state): State<AppState>,
    Path(session_id): Path<String>,
    Query(q): Query<WebRemoteTokenQuery>,
    headers: HeaderMap,
    ws: WebSocketUpgrade,
) -> Result<Response, ApiError> {
    let token = extract_web_remote_token(&headers, q.token.as_deref())
        .ok_or_else(|| ApiError::new(StatusCode::UNAUTHORIZED, "缺少 Web 远控会话凭据"))?;
    let session = state
        .web_remote
        .get_authorized_session(&session_id, &token)?;
    Ok(ws
        .on_upgrade(move |socket| handle_web_remote_signal_socket(socket, state, session))
        .into_response())
}

async fn handle_web_remote_signal_socket(
    socket: WebSocket,
    state: AppState,
    session: ActiveWebRemoteSession,
) {
    let (mut ws_tx, mut ws_rx) = socket.split();
    let (push_tx, mut push_rx) = mpsc::channel::<Value>(64);
    {
        if let Ok(mut slot) = session.signal_tx.lock() {
            *slot = Some(push_tx);
        }
    }
    let mut cancel_rx = session.cancel_tx.subscribe();
    let mut ping_ticker = tokio::time::interval(WS_PING_INTERVAL);
    ping_ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    ping_ticker.tick().await;

    let mut active_signal_ids: Vec<String> = Vec::new();

    loop {
        tokio::select! {
            biased;
            res = cancel_rx.changed() => {
                if res.is_err() || *cancel_rx.borrow() {
                    let _ = ws_tx.send(Message::Text(json!({
                        "type": "revoked",
                        "session_id": session.session_id,
                    }).to_string().into())).await;
                    break;
                }
            }
            maybe_out = push_rx.recv() => {
                let Some(val) = maybe_out else { break };
                if tokio::time::timeout(
                    WS_SEND_TIMEOUT,
                    ws_tx.send(Message::Text(val.to_string().into())),
                ).await.is_err() {
                    break;
                }
            }
            _ = ping_ticker.tick() => {
                if tokio::time::timeout(
                    WS_SEND_TIMEOUT,
                    ws_tx.send(Message::Ping(Vec::new().into())),
                ).await.is_err() {
                    break;
                }
            }
            incoming = ws_rx.next() => {
                match incoming {
                    Some(Ok(Message::Text(txt))) => {
                        let Ok(val) = serde_json::from_str::<Value>(&txt) else { continue };
                        let kind = val.get("type").and_then(Value::as_str).unwrap_or("");
                        let signal_id = val
                            .get("signal_id")
                            .and_then(Value::as_str)
                            .map(str::trim)
                            .filter(|s| !s.is_empty() && s.len() <= 96)
                            .unwrap_or("default")
                            .to_owned();
                        match kind {
                            "offer" => {
                                let Some(sdp) = val.get("sdp").and_then(Value::as_str) else { continue };
                                if sdp.len() > 64 * 1024 {
                                    continue;
                                }
                                if !state.bell_hub.has_active_node(&session.host_node_id) {
                                    let _ = ws_tx.send(Message::Text(json!({
                                        "type": "error",
                                        "signal_id": signal_id,
                                        "message": "目标主机信令通道不在线，将自动切换中继模式",
                                    }).to_string().into())).await;
                                    continue;
                                }
                                if !active_signal_ids.contains(&signal_id) && active_signal_ids.len() < 8 {
                                    active_signal_ids.push(signal_id.clone());
                                }
                                // Refresh ticket timestamps for each WebRTC offer within an active session.
                                let now = Utc::now();
                                let mut payload = session.ticket.payload.clone();
                                payload.issued_at = now.timestamp();
                                payload.expires_at = (now + ChronoDuration::seconds(CONTROL_TICKET_HANDSHAKE_TTL_SECS)).timestamp();
                                let fresh_ticket = sign_control_ticket(&state.signing_key, payload);
                                state.bell_hub.notify_node(
                                    &session.host_node_id,
                                    HubBellEvent::WebRtcSignal {
                                        session_id: session.session_id.clone(),
                                        signal_id,
                                        kind: "offer".into(),
                                        sdp: Some(sdp.to_owned()),
                                        candidate: None,
                                        ticket: Some(fresh_ticket),
                                        ice_servers: state.web_remote.ice_servers().to_vec(),
                                    },
                                );
                            }
                            "candidate" => {
                                let Some(cand) = val.get("candidate").and_then(Value::as_str) else { continue };
                                if cand.len() > 2048 {
                                    continue;
                                }
                                state.bell_hub.notify_node(
                                    &session.host_node_id,
                                    HubBellEvent::WebRtcSignal {
                                        session_id: session.session_id.clone(),
                                        signal_id,
                                        kind: "candidate".into(),
                                        sdp: None,
                                        candidate: Some(cand.to_owned()),
                                        ticket: None,
                                        ice_servers: Vec::new(),
                                    },
                                );
                            }
                            "close" => {
                                active_signal_ids.retain(|id| id != &signal_id);
                                state.bell_hub.notify_node(
                                    &session.host_node_id,
                                    HubBellEvent::WebRtcSignal {
                                        session_id: session.session_id.clone(),
                                        signal_id,
                                        kind: "close".into(),
                                        sdp: None,
                                        candidate: None,
                                        ticket: None,
                                        ice_servers: Vec::new(),
                                    },
                                );
                            }
                            _ => {}
                        }
                    }
                    Some(Ok(Message::Ping(p))) => {
                        let _ = ws_tx.send(Message::Pong(p)).await;
                    }
                    Some(Ok(Message::Close(_))) | Some(Err(_)) | None => break,
                    _ => {}
                }
            }
        }
    }

    if let Ok(mut slot) = session.signal_tx.lock() {
        *slot = None;
    }
    debug!(session_id = %session.session_id, "Web Remote signaling websocket closed");
}

/// `POST /api/v1/control/webrtc/signal` (Host -> Hub, Ed25519 device signed)
/// Forwards the controlled host's WebRTC SDP Answer / ICE candidates / error back to the browser.
pub async fn host_post_webrtc_signal(
    State(state): State<AppState>,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    let method = req.method().as_str().to_owned();
    let pq = path_and_query_from_req(&req);
    let headers = req.headers().clone();
    let bytes = axum::body::to_bytes(req.into_body(), 128 * 1024)
        .await
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, format!("read body failed: {e}")))?;

    let dev = authenticate_device_signature(
        state.store.as_ref(),
        &state.replay_cache,
        &method,
        &pq,
        &headers,
        &bytes,
    )
    .await?;
    let body: ControlWebRtcSignalRequest = parse_json(&bytes)?;

    let Some(sess) = state.web_remote.get_session_by_id(&body.session_id) else {
        return Ok(Json(json!({ "ok": false, "delivered": false })));
    };
    if sess.host_node_id != dev.node_id {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "无权向不属于本主机的远控会话发送信令",
        ));
    }

    let delivered = if let Ok(slot) = sess.signal_tx.lock() {
        if let Some(ref tx) = *slot {
            tx.try_send(json!({
                "type": body.kind,
                "signal_id": body.signal_id,
                "sdp": body.sdp,
                "candidate": body.candidate,
                "message": body.error,
            }))
            .is_ok()
        } else {
            false
        }
    } else {
        false
    };

    Ok(Json(json!({ "ok": true, "delivered": delivered })))
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct WebRemoteStreamQuery {
    #[serde(default)]
    pub token: Option<String>,
    #[serde(default)]
    pub display: Option<String>,
    #[serde(default)]
    pub display_id: Option<i32>,
    #[serde(default)]
    pub codec: Option<String>,
    #[serde(default)]
    pub fps: Option<u32>,
    #[serde(default)]
    pub bitrate_kbps: Option<u32>,
    #[serde(default)]
    pub max_edge: Option<u32>,
    #[serde(default)]
    pub quality: Option<u8>,
    #[serde(default)]
    pub audio: Option<bool>,
    #[serde(default)]
    pub hide_cursor: Option<bool>,
    #[serde(default)]
    pub lossless_refine: Option<bool>,
    #[serde(default)]
    pub target_width: Option<u16>,
    #[serde(default)]
    pub target_height: Option<u16>,
    #[serde(default)]
    pub target_scale_percent: Option<u16>,
}

struct HubVideoQueueInner {
    video: VecDeque<(Message, Option<u64>)>,
    refine: VecDeque<Message>,
    closed: bool,
}

#[derive(Clone)]
struct HubVideoQueue {
    inner: Arc<StdMutex<HubVideoQueueInner>>,
    notify: Arc<Notify>,
    max_delta: usize,
}

impl HubVideoQueue {
    fn new(max_delta: usize) -> Self {
        Self {
            inner: Arc::new(StdMutex::new(HubVideoQueueInner {
                video: VecDeque::with_capacity(max_delta + 2),
                refine: VecDeque::with_capacity(16),
                closed: false,
            })),
            notify: Arc::new(Notify::new()),
            max_delta: max_delta.max(2),
        }
    }

    fn push_idr(&self, item: (Message, Option<u64>)) -> bool {
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if g.closed {
            return false;
        }
        g.video.clear();
        g.refine.clear();
        g.video.push_back(item);
        drop(g);
        self.notify.notify_one();
        true
    }

    fn try_push_delta(&self, item: (Message, Option<u64>)) -> Result<(), bool> {
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if g.closed {
            return Err(true);
        }
        if g.video.len() >= self.max_delta {
            return Err(false);
        }
        g.video.push_back(item);
        drop(g);
        self.notify.notify_one();
        Ok(())
    }

    fn push_latest_image(&self, msg: Message) -> bool {
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if g.closed {
            return false;
        }
        g.video.clear();
        g.video.push_back((msg, None));
        drop(g);
        self.notify.notify_one();
        true
    }

    fn push_refine(&self, msg: Message) {
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if g.closed {
            return;
        }
        if g.refine.len() >= 12 {
            g.refine.pop_front();
        }
        g.refine.push_back(msg);
        drop(g);
        self.notify.notify_one();
    }

    fn close(&self) {
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        g.closed = true;
        drop(g);
        self.notify.notify_waiters();
    }

    async fn recv(&self) -> Option<(Message, Option<u64>)> {
        loop {
            let notified = self.notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            {
                let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(item) = g.video.pop_front() {
                    return Some(item);
                }
                if let Some(ref_msg) = g.refine.pop_front() {
                    return Some((ref_msg, None));
                }
                if g.closed {
                    return None;
                }
            }
            notified.await;
        }
    }
}

fn build_stream_start(q: &WebRemoteStreamQuery) -> ControlStreamStart {
    let codec = q
        .codec
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("h264")
        .to_ascii_lowercase();
    ControlStreamStart {
        display: q.display.clone(),
        display_id: q.display_id,
        codec,
        fps: q.fps.unwrap_or(60).clamp(1, 120),
        bitrate_bps: q.bitrate_kbps.unwrap_or(4_500).clamp(500, 20_000) * 1000,
        max_edge: q.max_edge.unwrap_or(1920).clamp(480, 3840),
        quality: q.quality.unwrap_or(76).clamp(35, 95),
        target_width: q.target_width.map(|v| v.clamp(640, 7680)),
        target_height: q.target_height.map(|v| v.clamp(480, 4320)),
        target_scale_percent: q.target_scale_percent.map(|v| v.clamp(100, 300)),
        audio: q.audio.unwrap_or(false),
        hide_cursor: q.hide_cursor.unwrap_or(false),
        pacing_ack: true,
        lossless_refine: q.lossless_refine.unwrap_or(false),
    }
}

struct RelayStreamPermit {
    counter: Arc<AtomicUsize>,
}

impl Drop for RelayStreamPermit {
    fn drop(&mut self) {
        self.counter.fetch_sub(1, Ordering::AcqRel);
    }
}

/// `GET /api/v1/web-remote/sessions/{session_id}/stream` (WebSocket fallback)
/// Automatic fallback when WebRTC P2P is unavailable or blocked by strict NAT/firewall.
pub async fn web_remote_fallback_stream_ws(
    State(state): State<AppState>,
    Path(session_id): Path<String>,
    Query(query): Query<WebRemoteStreamQuery>,
    headers: HeaderMap,
    ws: WebSocketUpgrade,
) -> Result<Response, ApiError> {
    let token = extract_web_remote_token(&headers, query.token.as_deref())
        .ok_or_else(|| ApiError::new(StatusCode::UNAUTHORIZED, "缺少 Web 远控会话凭据"))?;
    let session = state
        .web_remote
        .get_authorized_session(&session_id, &token)?;

    let prev = state
        .web_remote
        .active_relay_streams
        .fetch_add(1, Ordering::AcqRel);
    if prev >= state.web_remote.config.max_relay_streams {
        state
            .web_remote
            .active_relay_streams
            .fetch_sub(1, Ordering::AcqRel);
        return Err(ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "当前 Hub Web 远控中继并发已达上限，请稍后再试",
        ));
    }
    let permit = RelayStreamPermit {
        counter: Arc::clone(&state.web_remote.active_relay_streams),
    };

    let start = build_stream_start(&query);
    Ok(ws
        .on_upgrade(move |socket| async move {
            let _permit = permit;
            run_fallback_ws_bridge(socket, state, session, start).await;
        })
        .into_response())
}

async fn run_fallback_ws_bridge(
    mut socket: WebSocket,
    state: AppState,
    session: ActiveWebRemoteSession,
    start: ControlStreamStart,
) {
    let now = Utc::now();
    let mut payload = session.ticket.payload.clone();
    payload.issued_at = now.timestamp();
    payload.expires_at =
        (now + ChronoDuration::seconds(CONTROL_TICKET_HANDSHAKE_TTL_SECS)).timestamp();
    let fresh_ticket = sign_control_ticket(&state.signing_key, payload);
    let auth_bytes = match serde_json::to_vec(&fresh_ticket) {
        Ok(b) => b,
        Err(err) => {
            let _ = socket
                .send(Message::Text(
                    json!({ "type": "error", "fatal": true, "message": format!("票据序列化失败：{err}") })
                        .to_string()
                        .into(),
                ))
                .await;
            return;
        }
    };

    let (send, recv) = match state.web_remote.open_fallback_control_stream(&session).await {
        Ok(pair) => pair,
        Err(err) => {
            let _ = socket
                .send(Message::Text(
                    json!({ "type": "error", "fatal": true, "message": err })
                        .to_string()
                        .into(),
                ))
                .await;
            return;
        }
    };

    let stream = match tokio::time::timeout(
        Duration::from_secs(12),
        open_remote_control_stream_with_auth(send, recv, &auth_bytes, &start),
    )
    .await
    {
        Ok(Ok(s)) => s,
        Ok(Err(err)) => {
            let _ = socket
                .send(Message::Text(
                    json!({ "type": "error", "fatal": true, "message": format!("初始化远控画面流失败：{err}") })
                        .to_string()
                        .into(),
                ))
                .await;
            return;
        }
        Err(_) => {
            let _ = socket
                .send(Message::Text(
                    json!({ "type": "error", "fatal": true, "message": "初始化远控画面流超时" })
                        .to_string()
                        .into(),
                ))
                .await;
            return;
        }
    };

    let (mut ctrl_send, mut ctrl_recv) = stream.into_split();
    let (mut ws_tx, mut ws_rx) = socket.split();

    let (text_tx, mut text_rx) = mpsc::channel::<Message>(32);
    let (audio_tx, mut audio_rx) = mpsc::channel::<Message>(24);
    let video_queue = HubVideoQueue::new(10);
    let (cmd_tx, mut cmd_rx) = mpsc::channel::<Value>(64);
    let latest_hover: Arc<StdMutex<Option<Value>>> = Arc::new(StdMutex::new(None));
    let hover_notify = Arc::new(Notify::new());
    let latest_ack_pts = Arc::new(AtomicU64::new(0));
    let ack_notify = Arc::new(Notify::new());
    let mut cancel_rx = session.cancel_tx.subscribe();

    let _ = text_tx.try_send(Message::Text(
        json!({
            "type": "transport",
            "path": "relay",
            "transport": "hub_fallback",
        })
        .to_string()
        .into(),
    ));

    let (writer_done_tx, mut writer_done_rx) = tokio::sync::oneshot::channel::<()>();
    let (cmd_done_tx, mut cmd_done_rx) = tokio::sync::oneshot::channel::<()>();
    let (ctrl_done_tx, mut ctrl_done_rx) = tokio::sync::oneshot::channel::<()>();

    let writer_task = {
        let latest_ack_pts = Arc::clone(&latest_ack_pts);
        let ack_notify = Arc::clone(&ack_notify);
        let video_queue = video_queue.clone();
        tokio::spawn(async move {
            let mut ping_ticker = tokio::time::interval(WS_PING_INTERVAL);
            ping_ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            ping_ticker.tick().await;
            loop {
                tokio::select! {
                    biased;
                    maybe_text = text_rx.recv() => {
                        let Some(msg) = maybe_text else { break };
                        if tokio::time::timeout(WS_SEND_TIMEOUT, ws_tx.send(msg)).await.is_err() {
                            break;
                        }
                    }
                    maybe_audio = audio_rx.recv() => {
                        let Some(msg) = maybe_audio else { break };
                        if tokio::time::timeout(WS_SEND_TIMEOUT, ws_tx.send(msg)).await.is_err() {
                            break;
                        }
                    }
                    maybe_vid = video_queue.recv() => {
                        let Some((msg, maybe_pts)) = maybe_vid else { break };
                        if tokio::time::timeout(WS_SEND_TIMEOUT, ws_tx.send(msg)).await.is_err() {
                            break;
                        }
                        if let Some(pts_us) = maybe_pts {
                            if pts_us > 0 {
                                latest_ack_pts.store(pts_us, Ordering::Release);
                                ack_notify.notify_one();
                            }
                        }
                    }
                    _ = ping_ticker.tick() => {
                        if tokio::time::timeout(WS_SEND_TIMEOUT, ws_tx.send(Message::Ping(Vec::new().into()))).await.is_err() {
                            break;
                        }
                    }
                }
            }
            let _ = writer_done_tx.send(());
        })
    };

    let cmd_task = {
        let latest_hover = Arc::clone(&latest_hover);
        let hover_notify = Arc::clone(&hover_notify);
        let latest_ack_pts = Arc::clone(&latest_ack_pts);
        let ack_notify = Arc::clone(&ack_notify);
        tokio::spawn(async move {
            let mut last_acked = 0u64;
            loop {
                tokio::select! {
                    biased;
                    maybe_cmd = cmd_rx.recv() => {
                        let Some(cmd) = maybe_cmd else { break };
                        if send_stream_command(&mut ctrl_send, &cmd).await.is_err() {
                            break;
                        }
                    }
                    _ = hover_notify.notified() => {
                        let mv = latest_hover.lock().ok().and_then(|mut s| s.take());
                        if let Some(cmd) = mv {
                            if send_stream_command(&mut ctrl_send, &cmd).await.is_err() {
                                break;
                            }
                        }
                    }
                    _ = ack_notify.notified() => {
                        let pts = latest_ack_pts.load(Ordering::Acquire);
                        if pts > last_acked {
                            last_acked = pts;
                            if send_stream_command(&mut ctrl_send, &json!({ "type": "ack", "pts_us": pts })).await.is_err() {
                                break;
                            }
                        }
                    }
                }
            }
            let _ = cmd_done_tx.send(());
        })
    };

    let ctrl_task = {
        let text_tx = text_tx.clone();
        let audio_tx = audio_tx.clone();
        let video_queue = video_queue.clone();
        let cmd_tx = cmd_tx.clone();
        let sess_id = session.session_id.clone();
        let host_name = session.host_name.clone();
        let host_os = session.host_os.clone();
        tokio::spawn(async move {
            let mut need_kf = false;
            let mut last_kf_at = Instant::now() - Duration::from_secs(5);
            while let Ok(pkt) = recv_raw_stream_packet(&mut ctrl_recv).await {
                match pkt {
                    RawControlStreamPacket::Meta(m) => {
                        let meta_msg = json!({
                            "type": "meta",
                            "assetId": sess_id,
                            "name": host_name,
                            "kind": if matches!(host_os.as_str(), "android" | "harmonyos") { "phone" } else { "desktop" },
                            "platform": host_os,
                            "codec": m.codec,
                            "screenWidth": m.screen_width,
                            "screenHeight": m.screen_height,
                            "imageWidth": m.width,
                            "imageHeight": m.height,
                            "display": m.display,
                            "displayId": m.display_id,
                            "source": m.backend,
                            "cursorHidden": m.cursor_hidden,
                        });
                        if text_tx
                            .send(Message::Text(meta_msg.to_string().into()))
                            .await
                            .is_err()
                        {
                            break;
                        }
                        if !m.control_state.is_null() || !m.displays.is_null() {
                            let _ = text_tx.try_send(Message::Text(
                                json!({
                                    "type": "control",
                                    "controlState": m.control_state,
                                    "displays": m.displays,
                                })
                                .to_string()
                                .into(),
                            ));
                        }
                    }
                    RawControlStreamPacket::VideoRaw {
                        keyframe,
                        pts_us,
                        ws_packet,
                    } => {
                        if need_kf && !keyframe {
                            if last_kf_at.elapsed() >= Duration::from_millis(450) {
                                last_kf_at = Instant::now();
                                let _ = cmd_tx.try_send(json!({ "type": "keyframe" }));
                            }
                            continue;
                        }
                        let item = (Message::Binary(ws_packet.into()), Some(pts_us));
                        if keyframe {
                            if !video_queue.push_idr(item) {
                                break;
                            }
                            need_kf = false;
                        } else {
                            match video_queue.try_push_delta(item) {
                                Ok(()) => {}
                                Err(true) => break,
                                Err(false) => {
                                    need_kf = true;
                                    if last_kf_at.elapsed() >= Duration::from_millis(450) {
                                        last_kf_at = Instant::now();
                                        let _ = cmd_tx.try_send(json!({ "type": "keyframe" }));
                                    }
                                }
                            }
                        }
                    }
                    RawControlStreamPacket::RefineRaw(ws_packet) => {
                        video_queue.push_refine(Message::Binary(ws_packet.into()));
                    }
                    RawControlStreamPacket::Image(img) => {
                        if !video_queue.push_latest_image(Message::Binary(img.data.into())) {
                            break;
                        }
                    }
                    RawControlStreamPacket::AudioRaw(ws_packet) => {
                        let _ = audio_tx.try_send(Message::Binary(ws_packet.into()));
                    }
                    RawControlStreamPacket::Event(ev) => {
                        if text_tx
                            .send(Message::Text(ev.to_string().into()))
                            .await
                            .is_err()
                        {
                            break;
                        }
                    }
                }
            }
            video_queue.close();
            let _ = ctrl_done_tx.send(());
        })
    };

    loop {
        tokio::select! {
            biased;
            res = cancel_rx.changed() => {
                if res.is_err() || *cancel_rx.borrow() {
                    let _ = text_tx.try_send(Message::Text(json!({
                        "type": "error",
                        "code": "session_revoked",
                        "fatal": true,
                        "message": "远控会话已断开或失效",
                    }).to_string().into()));
                    break;
                }
            }
            _ = &mut writer_done_rx => break,
            _ = &mut cmd_done_rx => break,
            _ = &mut ctrl_done_rx => break,
            ws_msg = ws_rx.next() => {
                match ws_msg {
                    Some(Ok(Message::Text(txt))) => {
                        let Ok(cmd) = serde_json::from_str::<Value>(&txt) else { continue };
                        let is_hover = cmd.get("type").and_then(Value::as_str) == Some("input")
                            && cmd.get("payload")
                                .and_then(|p| p.get("kind").and_then(Value::as_str))
                                .unwrap_or("mouse")
                                .eq_ignore_ascii_case("mouse")
                            && cmd.get("payload")
                                .and_then(|p| p.get("action").and_then(Value::as_str))
                                .is_some_and(|a| a.eq_ignore_ascii_case("move"));
                        if is_hover {
                            if let Ok(mut slot) = latest_hover.lock() {
                                *slot = Some(cmd);
                            }
                            hover_notify.notify_one();
                        } else if cmd_tx.try_send(cmd).is_err() {
                            // Drop overflow only if channel closed
                            if cmd_tx.is_closed() {
                                break;
                            }
                        }
                    }
                    Some(Ok(Message::Close(_))) | Some(Err(_)) | None => break,
                    _ => {}
                }
            }
        }
    }

    video_queue.close();
    writer_task.abort();
    cmd_task.abort();
    ctrl_task.abort();
}

#[derive(Debug, Deserialize)]
pub struct WebRemoteInvokeBody {
    pub action: String,
    #[serde(default)]
    pub params: Value,
    #[serde(default)]
    pub timeout_ms: Option<u64>,
}

/// `POST /api/v1/web-remote/sessions/{session_id}/invoke`
/// Fallback RPC endpoint when running over Hub relay mode (in WebRTC P2P mode, RPCs go straight
/// over the DataChannel without hitting Hub).
pub async fn web_remote_invoke(
    State(state): State<AppState>,
    Path(session_id): Path<String>,
    headers: HeaderMap,
    Json(body): Json<WebRemoteInvokeBody>,
) -> Result<Json<Value>, ApiError> {
    let token = extract_web_remote_token(&headers, None)
        .ok_or_else(|| ApiError::new(StatusCode::UNAUTHORIZED, "缺少 Web 远控会话凭据"))?;
    let session = state
        .web_remote
        .get_authorized_session(&session_id, &token)?;
    let action = body.action.trim().to_owned();
    if !ALLOWED_WEB_REMOTE_RPC_ACTIONS.contains(&action.as_str()) {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            format!("远控会话不支持操作：{action}"),
        ));
    }

    let now = Utc::now();
    let mut payload = session.ticket.payload.clone();
    payload.issued_at = now.timestamp();
    payload.expires_at =
        (now + ChronoDuration::seconds(CONTROL_TICKET_HANDSHAKE_TTL_SECS)).timestamp();
    let fresh_ticket = sign_control_ticket(&state.signing_key, payload);
    let auth_bytes = serde_json::to_vec(&fresh_ticket)
        .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;

    let (send, recv) = state
        .web_remote
        .open_fallback_control_stream(&session)
        .await
        .map_err(|e| ApiError::new(StatusCode::BAD_GATEWAY, e))?;
    let rpc = ControlRpcRequest {
        action: action.clone(),
        params: if body.params.is_null() {
            json!({})
        } else {
            body.params
        },
        ai: false,
    };
    let timeout = Duration::from_millis(body.timeout_ms.unwrap_or(15_000).clamp(1_000, 60_000));
    let resp = tokio::time::timeout(
        timeout,
        astmora_control::invoke_control_rpc_with_auth(send, recv, &auth_bytes, &rpc),
    )
    .await
    .map_err(|_| ApiError::new(StatusCode::GATEWAY_TIMEOUT, "远控指令执行超时"))?
    .map_err(|e| ApiError::new(StatusCode::BAD_GATEWAY, format!("远控指令执行失败：{e}")))?;

    if !resp.ok {
        return Err(ApiError::new(
            StatusCode::BAD_GATEWAY,
            resp.error.unwrap_or_else(|| format!("执行 {action} 失败")),
        ));
    }
    Ok(Json(json!({
        "ok": true,
        "session_id": session_id,
        "action": action,
        "result": resp.result,
    })))
}

/// `DELETE /api/v1/web-remote/sessions/{session_id}`
pub async fn web_remote_disconnect(
    State(state): State<AppState>,
    Path(session_id): Path<String>,
    Query(q): Query<WebRemoteTokenQuery>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    let token = extract_web_remote_token(&headers, q.token.as_deref())
        .ok_or_else(|| ApiError::new(StatusCode::UNAUTHORIZED, "缺少 Web 远控会话凭据"))?;
    let session = state
        .web_remote
        .get_authorized_session(&session_id, &token)?;

    let _ = state
        .store
        .revoke_control_session(&session.session_id, state.web_remote.gateway_node_id(), Utc::now())
        .await;
    state.web_remote.revoke_session(&session.session_id, "closed");
    state.bell_hub.notify_node(
        &session.host_node_id,
        HubBellEvent::ControlSessionRevoked {
            session_id: session.session_id.clone(),
            reason: "closed".into(),
        },
    );
    Ok(Json(json!({ "ok": true, "session_id": session.session_id })))
}
