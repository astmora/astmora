//! Direct Browser <-> Host WebRTC P2P remote control engine powered by pure-Rust `str0m`.
//!
//! Signaling (SDP Offer/Answer + ICE candidates + Hub-signed control ticket) travels through
//! Astmora Hub with zero video traffic; once ICE + DTLS + SCTP complete, all H.264 video frames,
//! RGB 4:4:4 lossless refinements, PCM audio, mouse/keyboard input, and safe desktop RPCs flow
//! directly over an encrypted P2P WebRTC DataChannel.

use std::{
    collections::{BTreeSet, HashMap, VecDeque},
    net::{IpAddr, Ipv4Addr, SocketAddr, SocketAddrV4},
    sync::{
        atomic::{AtomicI32, Ordering},
        Arc, Mutex as StdMutex,
    },
    time::{Duration, Instant},
};

use serde_json::{json, Value};
use str0m::{
    change::SdpOffer,
    channel::ChannelId,
    net::{Protocol, Receive},
    Candidate, Event, IceConnectionState, Input, Output, Rtc,
};
use tokio::{
    net::UdpSocket,
    sync::{mpsc, watch, Notify},
};
use tracing::{debug, info};
use uuid::Uuid;

use crate::{
    desktop::{desktop_status_snapshot, execute_local_action, StreamInputWorker},
    proto::{
        ControlStreamStart, WEBRTC_CHUNK_HEADER_BYTES, WEBRTC_CHUNK_MAGIC, WEBRTC_MAX_CHUNK_PAYLOAD,
    },
    stream_engine::{spawn_local_stream, ControlStreamCommand, ControlStreamPacket, LocalStreamHandle},
};

const STUN_BINDING_REQUEST: u16 = 0x0001;
const STUN_BINDING_SUCCESS: u16 = 0x0101;
const STUN_MAGIC_COOKIE: u32 = 0x2112_A442;
const ATTR_MAPPED_ADDRESS: u16 = 0x0001;
const ATTR_XOR_MAPPED_ADDRESS: u16 = 0x0020;

const DEFAULT_STUN_ADDRS: &[&str] = &[
    "106.12.251.52:3478",
    "106.13.248.6:3478",
    "106.12.251.31:3478",
    "106.12.71.140:3478",
];

const DEFAULT_STUN_HOSTNAMES: &[&str] = &[
    "stun.miwifi.com:3478",
    "stun.qq.com:3478",
    "stun.l.google.com:19302",
];

const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(20);
const STUN_PROBE_BUDGET: Duration = Duration::from_millis(650);
const MAX_SCTP_BUFFERED_BYTES: usize = 512 * 1024;
const SCTP_LOW_WATERMARK: usize = 96 * 1024;
const MAX_OUTBOUND_VIDEO_CHUNKS: usize = 96;

/// Safe remote-desktop RPC actions permitted over an invite-code WebRTC DataChannel.
const ALLOWED_WEBRTC_RPC_ACTIONS: &[&str] = &[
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

#[derive(Clone, Debug)]
pub struct WebRtcHostMetadata {
    pub session_id: String,
    pub host_name: String,
    pub host_platform: String,
}

#[derive(Clone, Debug)]
pub enum WebRtcOutboundSignal {
    Answer { sdp: String },
    Candidate { candidate: String },
    Error { message: String },
    Closed,
}

enum WebRtcSignalInput {
    RemoteCandidate(String),
    Close,
}

#[derive(Clone)]
pub struct WebRtcSessionHandle {
    cmd_tx: mpsc::Sender<WebRtcSignalInput>,
}

impl WebRtcSessionHandle {
    pub async fn add_remote_candidate(&self, candidate: String) -> bool {
        self.cmd_tx
            .send(WebRtcSignalInput::RemoteCandidate(candidate))
            .await
            .is_ok()
    }

    pub async fn close(&self) {
        let _ = self.cmd_tx.send(WebRtcSignalInput::Close).await;
    }
}

/// Encodes a binary payload into 1 or more WebRTC DataChannel binary frames.
/// Payloads `<= WEBRTC_MAX_CHUNK_PAYLOAD` are sent verbatim without wrapping; larger payloads
/// are split using `[0x05][msg_id: u32 BE][chunk_idx: u16 BE][chunk_total: u16 BE][bytes...]`.
pub fn encode_webrtc_binary_frames(payload: Vec<u8>, msg_id: u32) -> Vec<Vec<u8>> {
    if payload.len() <= WEBRTC_MAX_CHUNK_PAYLOAD {
        return vec![payload];
    }
    let total = payload.len().div_ceil(WEBRTC_MAX_CHUNK_PAYLOAD);
    if total > u16::MAX as usize {
        return Vec::new();
    }
    let total_u16 = total as u16;
    let mut out = Vec::with_capacity(total);
    for (idx, chunk) in payload.chunks(WEBRTC_MAX_CHUNK_PAYLOAD).enumerate() {
        let mut frame = Vec::with_capacity(WEBRTC_CHUNK_HEADER_BYTES + chunk.len());
        frame.push(WEBRTC_CHUNK_MAGIC);
        frame.extend_from_slice(&msg_id.to_be_bytes());
        frame.extend_from_slice(&(idx as u16).to_be_bytes());
        frame.extend_from_slice(&total_u16.to_be_bytes());
        frame.extend_from_slice(chunk);
        out.push(frame);
    }
    out
}

fn is_overlay_or_virtual_iface(name: &str) -> bool {
    let lower = name.trim().to_ascii_lowercase();
    lower.starts_with("astmora")
        || lower.starts_with("docker")
        || lower.starts_with("br-")
        || lower.starts_with("veth")
        || lower.starts_with("virbr")
        || lower.starts_with("tailscale")
        || lower.starts_with("utun")
        || lower.starts_with("tun")
        || lower.starts_with("wg")
        || lower.starts_with("zt")
        || lower.starts_with("lo")
        || lower.contains("vethernet")
        || lower.contains("wsl")
}

fn detect_primary_lan_ipv4() -> Option<Ipv4Addr> {
    let sock = std::net::UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).ok()?;
    for target in ["223.5.5.5:53", "8.8.8.8:53"] {
        if sock.connect(target).is_ok() {
            if let Ok(SocketAddr::V4(v4)) = sock.local_addr() {
                let ip = *v4.ip();
                if !ip.is_unspecified() && !ip.is_loopback() && !ip.is_link_local() {
                    return Some(ip);
                }
            }
        }
    }
    None
}

fn collect_local_bind_ipv4s() -> Vec<Ipv4Addr> {
    let mut out = Vec::new();
    let mut seen = BTreeSet::new();

    if let Some(primary) = detect_primary_lan_ipv4() {
        if seen.insert(primary) {
            out.push(primary);
        }
    }

    if let Ok(ifaces) = if_addrs::get_if_addrs() {
        for iface in ifaces {
            if iface.is_loopback() || is_overlay_or_virtual_iface(&iface.name) {
                continue;
            }
            if let IpAddr::V4(v4) = iface.ip() {
                if v4.is_unspecified()
                    || v4.is_loopback()
                    || v4.is_link_local()
                    || v4.is_multicast()
                    || v4.is_broadcast()
                {
                    continue;
                }
                if seen.insert(v4) && out.len() < 4 {
                    out.push(v4);
                }
            }
        }
    }

    // Always bind loopback as well so same-host browser sessions and local E2E tests
    // can punch ICE directly on 127.0.0.1 even offline.
    if seen.insert(Ipv4Addr::LOCALHOST) {
        out.push(Ipv4Addr::LOCALHOST);
    }
    out
}

fn build_stun_binding_request(txid: [u8; 12]) -> [u8; 20] {
    let mut pkt = [0u8; 20];
    pkt[0..2].copy_from_slice(&STUN_BINDING_REQUEST.to_be_bytes());
    pkt[2..4].copy_from_slice(&0u16.to_be_bytes());
    pkt[4..8].copy_from_slice(&STUN_MAGIC_COOKIE.to_be_bytes());
    pkt[8..20].copy_from_slice(&txid);
    pkt
}

fn parse_stun_binding_response(buf: &[u8], expected_txid: &[u8; 12]) -> Option<SocketAddrV4> {
    if buf.len() < 20 {
        return None;
    }
    let msg_type = u16::from_be_bytes([buf[0], buf[1]]);
    let msg_len = u16::from_be_bytes([buf[2], buf[3]]) as usize;
    let cookie = u32::from_be_bytes([buf[4], buf[5], buf[6], buf[7]]);
    if msg_type != STUN_BINDING_SUCCESS || cookie != STUN_MAGIC_COOKIE || &buf[8..20] != expected_txid
    {
        return None;
    }
    let end = (20 + msg_len).min(buf.len());
    let mut offset = 20;
    let mut fallback: Option<SocketAddrV4> = None;

    while offset + 4 <= end {
        let attr_type = u16::from_be_bytes([buf[offset], buf[offset + 1]]);
        let attr_len = u16::from_be_bytes([buf[offset + 2], buf[offset + 3]]) as usize;
        let val_start = offset + 4;
        let val_end = val_start + attr_len;
        if val_end > end {
            break;
        }
        let val = &buf[val_start..val_end];
        if attr_len >= 8 && val[1] == 0x01 {
            if attr_type == ATTR_XOR_MAPPED_ADDRESS {
                let port = u16::from_be_bytes([val[2], val[3]]) ^ ((STUN_MAGIC_COOKIE >> 16) as u16);
                let ip_bits = u32::from_be_bytes([val[4], val[5], val[6], val[7]]) ^ STUN_MAGIC_COOKIE;
                if port != 0 {
                    return Some(SocketAddrV4::new(Ipv4Addr::from(ip_bits), port));
                }
            } else if attr_type == ATTR_MAPPED_ADDRESS && fallback.is_none() {
                let port = u16::from_be_bytes([val[2], val[3]]);
                let ip = Ipv4Addr::new(val[4], val[5], val[6], val[7]);
                if port != 0 {
                    fallback = Some(SocketAddrV4::new(ip, port));
                }
            }
        }
        let padded = (attr_len + 3) & !3;
        offset = val_start + padded;
    }
    fallback
}

async fn resolve_stun_targets(ice_servers: &[String]) -> Vec<SocketAddr> {
    if let Ok(raw) = std::env::var("ASTMORA_WEBRTC_STUN_SERVERS") {
        let trimmed = raw.trim();
        if matches!(
            trimmed.to_ascii_lowercase().as_str(),
            "0" | "off" | "none" | "false" | "disabled"
        ) {
            return Vec::new();
        }
        if !trimmed.is_empty() {
            let mut out = Vec::new();
            for item in trimmed.split(',') {
                let clean = item
                    .trim()
                    .trim_start_matches("stun:")
                    .trim_start_matches("stuns:");
                if let Ok(addr) = clean.parse::<SocketAddr>() {
                    out.push(addr);
                } else if let Ok(Ok(addrs)) =
                    tokio::time::timeout(Duration::from_millis(250), tokio::net::lookup_host(clean))
                        .await
                {
                    if let Some(v4) = addrs.into_iter().find(|a| a.is_ipv4()) {
                        out.push(v4);
                    }
                }
            }
            if !out.is_empty() {
                return out;
            }
        }
    }

    let mut targets: Vec<SocketAddr> = DEFAULT_STUN_ADDRS
        .iter()
        .filter_map(|s| s.parse::<SocketAddr>().ok())
        .collect();
    let mut seen: BTreeSet<SocketAddr> = targets.iter().copied().collect();

    let mut hostnames: Vec<String> = Vec::new();
    for raw in ice_servers {
        let trimmed = raw.trim();
        if let Some(rest) = trimmed.strip_prefix("stun:") {
            let host_port = if rest.contains(':') {
                rest.to_owned()
            } else {
                format!("{rest}:3478")
            };
            if let Ok(addr) = host_port.parse::<SocketAddr>() {
                if seen.insert(addr) {
                    targets.push(addr);
                }
            } else {
                hostnames.push(host_port);
            }
        }
    }
    for h in DEFAULT_STUN_HOSTNAMES {
        if hostnames.len() < 4 {
            hostnames.push((*h).to_owned());
        }
    }

    for h in hostnames.into_iter().take(4) {
        if let Ok(Ok(addrs)) =
            tokio::time::timeout(Duration::from_millis(200), tokio::net::lookup_host(h)).await
        {
            if let Some(v4) = addrs.into_iter().find(|a| a.is_ipv4()) {
                if seen.insert(v4) {
                    targets.push(v4);
                }
            }
        }
    }
    targets
}

async fn probe_srflx_on_socket(socket: &UdpSocket, targets: &[SocketAddr]) -> Vec<SocketAddr> {
    if targets.is_empty() {
        return Vec::new();
    }
    let mut txids: Vec<[u8; 12]> = Vec::with_capacity(targets.len());
    for target in targets {
        let u = Uuid::now_v7();
        let mut txid = [0u8; 12];
        txid.copy_from_slice(&u.as_bytes()[4..16]);
        let pkt = build_stun_binding_request(txid);
        let _ = socket.send_to(&pkt, target).await;
        txids.push(txid);
    }

    let mut discovered = BTreeSet::new();
    let deadline = tokio::time::Instant::now() + STUN_PROBE_BUDGET;
    let mut buf = [0u8; 512];
    while tokio::time::Instant::now() < deadline {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        match tokio::time::timeout(remaining, socket.recv_from(&mut buf)).await {
            Ok(Ok((n, _src))) => {
                for txid in &txids {
                    if let Some(mapped) = parse_stun_binding_response(&buf[..n], txid) {
                        let ip = *mapped.ip();
                        if !ip.is_unspecified() && !ip.is_loopback() && !ip.is_link_local() {
                            discovered.insert(SocketAddr::V4(mapped));
                        }
                        break;
                    }
                }
                if discovered.len() >= 2 {
                    break;
                }
            }
            Ok(Err(_)) | Err(_) => break,
        }
    }
    discovered.into_iter().collect()
}

fn is_mouse_move_payload(payload: &Value) -> bool {
    let kind = payload
        .get("kind")
        .and_then(Value::as_str)
        .unwrap_or("mouse");
    let action = payload.get("action").and_then(Value::as_str).unwrap_or("");
    kind.eq_ignore_ascii_case("mouse") && action.eq_ignore_ascii_case("move")
}

fn parse_stream_start_from_json(val: &Value) -> ControlStreamStart {
    ControlStreamStart {
        display: val
            .get("display")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned),
        display_id: val
            .get("display_id")
            .or_else(|| val.get("displayId"))
            .and_then(Value::as_i64)
            .map(|v| v.max(0) as i32),
        codec: val
            .get("codec")
            .and_then(Value::as_str)
            .unwrap_or("h264")
            .to_owned(),
        fps: val
            .get("fps")
            .and_then(Value::as_u64)
            .map(|v| (v as u32).clamp(1, 120))
            .unwrap_or(60),
        bitrate_bps: val
            .get("bitrate_kbps")
            .and_then(Value::as_u64)
            .map(|v| (v as u32).clamp(500, 35_000) * 1000)
            .or_else(|| {
                val.get("bitrate_bps")
                    .and_then(Value::as_u64)
                    .map(|v| (v as u32).clamp(500_000, 35_000_000))
            })
            .unwrap_or(8_000_000),
        max_edge: val
            .get("max_edge")
            .and_then(Value::as_u64)
            .map(|v| (v as u32).clamp(480, 4096))
            .unwrap_or(2560),
        quality: val
            .get("quality")
            .and_then(Value::as_u64)
            .map(|v| (v as u8).clamp(35, 95))
            .unwrap_or(78),
        audio: val.get("audio").and_then(Value::as_bool).unwrap_or(false),
        hide_cursor: val
            .get("hide_cursor")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        pacing_ack: val
            .get("pacing_ack")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        lossless_refine: val
            .get("lossless_refine")
            .and_then(Value::as_bool)
            .unwrap_or(true),
        target_width: val
            .get("target_width")
            .and_then(Value::as_u64)
            .map(|v| v.clamp(640, 7680) as u16),
        target_height: val
            .get("target_height")
            .and_then(Value::as_u64)
            .map(|v| v.clamp(480, 4320) as u16),
        target_scale_percent: val
            .get("target_scale_percent")
            .and_then(Value::as_u64)
            .map(|v| v.clamp(100, 300) as u16),
    }
}

/// Spawns a live direct P2P WebRTC remote-control host session for an incoming browser SDP Offer.
///
/// Immediately returns a [`WebRtcSessionHandle`] for injecting trickled remote ICE candidates
/// and a receiver that emits [`WebRtcOutboundSignal::Answer`] first (with gathered host + STUN
/// server-reflexive candidates already embedded), followed by any error/close signals.
pub async fn spawn_webrtc_control_session(
    offer_sdp: String,
    ice_servers: Vec<String>,
    meta: WebRtcHostMetadata,
    cancel_rx: watch::Receiver<bool>,
    on_connected: Option<Box<dyn FnOnce() -> Result<(), String> + Send>>,
) -> Result<(WebRtcSessionHandle, mpsc::Receiver<WebRtcOutboundSignal>), String> {
    let offer = SdpOffer::from_sdp_string(&offer_sdp)
        .map_err(|e| format!("无效的 WebRTC SDP Offer：{e}"))?;

    let bind_ips = collect_local_bind_ipv4s();
    let mut sockets: Vec<(SocketAddr, Arc<UdpSocket>)> = Vec::new();
    for ip in bind_ips {
        match UdpSocket::bind(SocketAddr::new(IpAddr::V4(ip), 0)).await {
            Ok(sock) => {
                if let Ok(local_addr) = sock.local_addr() {
                    sockets.push((local_addr, Arc::new(sock)));
                }
            }
            Err(err) => {
                debug!(%ip, %err, "skipping WebRTC UDP bind address");
            }
        }
    }
    if sockets.is_empty() {
        let sock = UdpSocket::bind("127.0.0.1:0")
            .await
            .map_err(|e| format!("绑定 WebRTC UDP 端口失败：{e}"))?;
        let local_addr = sock
            .local_addr()
            .map_err(|e| format!("读取本地 UDP 地址失败：{e}"))?;
        sockets.push((local_addr, Arc::new(sock)));
    }

    // Probe RFC 5389 STUN on the primary non-loopback socket so our public NAT address is
    // included right inside the SDP Answer (saves an entire signaling RTT).
    let primary_non_loopback = sockets
        .iter()
        .find(|(addr, _)| !addr.ip().is_loopback())
        .map(|(a, s)| (*a, Arc::clone(s)));
    let srflx_addrs: Vec<(SocketAddr, SocketAddr)> =
        if let Some((base_addr, ref sock)) = primary_non_loopback {
            let stun_targets = resolve_stun_targets(&ice_servers).await;
            probe_srflx_on_socket(sock, &stun_targets)
                .await
                .into_iter()
                .map(|ext| (ext, base_addr))
                .collect()
        } else {
            Vec::new()
        };

    let crypto = Arc::new(str0m::crypto::from_feature_flags());
    let mut rtc = Rtc::builder()
        .set_crypto_provider(crypto)
        .build(Instant::now());

    for (local_addr, _) in &sockets {
        if let Ok(cand) = Candidate::host(*local_addr, "udp") {
            rtc.add_local_candidate(cand);
        }
    }
    for (ext_addr, base_addr) in &srflx_addrs {
        if let Ok(cand) = Candidate::server_reflexive(*ext_addr, *base_addr, "udp") {
            rtc.add_local_candidate(cand);
        }
    }

    let answer = rtc
        .sdp_api()
        .accept_offer(offer)
        .map_err(|e| format!("接受 WebRTC Offer 失败：{e}"))?;
    let answer_sdp = answer.to_sdp_string();

    let (cmd_tx, cmd_rx) = mpsc::channel::<WebRtcSignalInput>(64);
    let (out_tx, out_rx) = mpsc::channel::<WebRtcOutboundSignal>(32);

    let _ = out_tx
        .send(WebRtcOutboundSignal::Answer { sdp: answer_sdp })
        .await;

    info!(
        session_id = %meta.session_id,
        host_candidates = sockets.len(),
        srflx_candidates = srflx_addrs.len(),
        "spawned WebRTC P2P control host session"
    );

    tokio::spawn(run_webrtc_session_loop(
        rtc,
        sockets,
        meta,
        cmd_rx,
        out_tx,
        cancel_rx,
        on_connected,
    ));

    Ok((WebRtcSessionHandle { cmd_tx }, out_rx))
}

struct OutboundFrame {
    binary: bool,
    data: Vec<u8>,
}

async fn run_webrtc_session_loop(
    mut rtc: Rtc,
    sockets: Vec<(SocketAddr, Arc<UdpSocket>)>,
    meta: WebRtcHostMetadata,
    mut cmd_rx: mpsc::Receiver<WebRtcSignalInput>,
    out_tx: mpsc::Sender<WebRtcOutboundSignal>,
    mut cancel_rx: watch::Receiver<bool>,
    mut on_connected: Option<Box<dyn FnOnce() -> Result<(), String> + Send>>,
) {
    let mut sock_map: HashMap<SocketAddr, Arc<UdpSocket>> = HashMap::new();
    let default_sock = Arc::clone(&sockets[0].1);
    let (udp_tx, mut udp_rx) = mpsc::channel::<(SocketAddr, SocketAddr, Vec<u8>)>(512);
    let mut udp_tasks = Vec::with_capacity(sockets.len());

    for (local_addr, sock) in sockets {
        sock_map.insert(local_addr, Arc::clone(&sock));
        let tx = udp_tx.clone();
        udp_tasks.push(tokio::spawn(async move {
            let mut buf = vec![0u8; 2048];
            loop {
                match sock.recv_from(&mut buf).await {
                    Ok((n, src)) => {
                        if tx.try_send((local_addr, src, buf[..n].to_vec())).is_err() {
                            if tx.is_closed() {
                                break;
                            }
                        }
                    }
                    Err(_) => break,
                }
            }
        }));
    }
    drop(udp_tx);

    let mut active_channel_id: Option<ChannelId> = None;
    let mut connected_at: Option<Instant> = None;
    let handshake_deadline = tokio::time::Instant::now() + HANDSHAKE_TIMEOUT;

    let mut local_stream: Option<LocalStreamHandle> = None;
    let active_display_id = Arc::new(AtomicI32::new(0));
    let active_display_name: Arc<StdMutex<Option<String>>> = Arc::new(StdMutex::new(None));

    // Control / RPC / input async event feedback channel -> DataChannel text messages.
    let (ev_tx, mut ev_rx) = mpsc::channel::<Value>(64);
    let (input_tx, mut input_rx) = mpsc::channel::<Value>(64);
    let latest_move: Arc<StdMutex<Option<Value>>> = Arc::new(StdMutex::new(None));
    let move_notify = Arc::new(Notify::new());
    let input_worker = Arc::new(StreamInputWorker::spawn(ev_tx.clone(), input_tx.clone()));

    let input_task = {
        let latest_move = Arc::clone(&latest_move);
        let move_notify = Arc::clone(&move_notify);
        let ev_tx = ev_tx.clone();
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    biased;
                    maybe_cmd = input_rx.recv() => {
                        let Some(payload) = maybe_cmd else { break };
                        if let Ok(mut slot) = latest_move.lock() {
                            *slot = None;
                        }
                        if let Err(err) = execute_local_action("input.action", &payload, false).await {
                            let _ = ev_tx.try_send(json!({ "type": "input_error", "message": err }));
                        }
                    }
                    _ = move_notify.notified() => {
                        let mv = latest_move.lock().ok().and_then(|mut slot| slot.take());
                        if let Some(payload) = mv {
                            if let Err(err) = execute_local_action("input.action", &payload, false).await {
                                let _ = ev_tx.try_send(json!({ "type": "input_error", "message": err }));
                            }
                        }
                    }
                }
            }
        })
    };

    // High-priority queue (meta, control, pong, rpc_resp, audio) vs droppable video queue.
    let mut priority_queue: VecDeque<OutboundFrame> = VecDeque::new();
    let mut video_queue: VecDeque<OutboundFrame> = VecDeque::new();
    let mut next_msg_id: u32 = 1;
    let mut need_keyframe_recovery = false;
    let mut last_recovery_kf_at = Instant::now() - Duration::from_secs(5);

    'outer: while rtc.is_alive() {
        if *cancel_rx.borrow() {
            rtc.disconnect();
            break;
        }

        // Flush queued DataChannel messages while SCTP has room.
        if let Some(cid) = active_channel_id {
            if let Some(mut ch) = rtc.channel(cid) {
                while let Some(front) = priority_queue.front() {
                    match ch.write(front.binary, &front.data) {
                        Ok(true) => {
                            priority_queue.pop_front();
                        }
                        Ok(false) => break,
                        Err(_) => break,
                    }
                }
                if priority_queue.is_empty() {
                    while let Some(front) = video_queue.front() {
                        if ch.buffered_amount() > MAX_SCTP_BUFFERED_BYTES {
                            break;
                        }
                        match ch.write(front.binary, &front.data) {
                            Ok(true) => {
                                video_queue.pop_front();
                            }
                            Ok(false) => break,
                            Err(_) => break,
                        }
                    }
                }
            }
        }

        // Drain all str0m outputs until the next Timeout instant.
        let timeout_at = loop {
            match rtc.poll_output() {
                Ok(Output::Timeout(t)) => break t,
                Ok(Output::Transmit(tx)) => {
                    let sock = sock_map.get(&tx.source).unwrap_or(&default_sock);
                    let _ = sock.send_to(&tx.contents, tx.destination).await;
                }
                Ok(Output::Event(ev)) => match ev {
                    Event::Connected => {
                        connected_at = Some(Instant::now());
                        info!(session_id = %meta.session_id, "WebRTC P2P ICE+DTLS connected");
                    }
                    Event::IceConnectionStateChange(IceConnectionState::Disconnected) => {
                        debug!(session_id = %meta.session_id, "WebRTC ICE disconnected");
                        break 'outer;
                    }
                    Event::ChannelOpen(cid, label) => {
                        info!(session_id = %meta.session_id, %label, "WebRTC DataChannel open");
                        if let Some(cb) = on_connected.take() {
                            if let Err(msg) = cb() {
                                let err_msg = json!({
                                    "type": "error",
                                    "code": "ticket_rejected",
                                    "fatal": true,
                                    "message": msg,
                                })
                                .to_string();
                                if let Some(mut ch) = rtc.channel(cid) {
                                    let _ = ch.write(false, err_msg.as_bytes());
                                }
                                rtc.disconnect();
                                break 'outer;
                            }
                        }
                        active_channel_id = Some(cid);
                        if let Some(mut ch) = rtc.channel(cid) {
                            ch.set_buffered_amount_low_threshold(SCTP_LOW_WATERMARK);
                        }
                        let transport_ev = json!({
                            "type": "transport",
                            "path": "direct",
                            "transport": "webrtc_p2p",
                        });
                        priority_queue.push_back(OutboundFrame {
                            binary: false,
                            data: transport_ev.to_string().into_bytes(),
                        });
                    }
                    Event::ChannelData(data) => {
                        if !data.binary {
                            if let Ok(val) = serde_json::from_slice::<Value>(&data.data) {
                                handle_dc_json_command(
                                    val,
                                    &mut local_stream,
                                    &active_display_id,
                                    &active_display_name,
                                    &input_worker,
                                    &input_tx,
                                    &latest_move,
                                    &move_notify,
                                    &ev_tx,
                                    &mut priority_queue,
                                );
                            }
                        }
                    }
                    Event::ChannelClose(cid) => {
                        if active_channel_id == Some(cid) {
                            debug!(session_id = %meta.session_id, "WebRTC DataChannel closed");
                            break 'outer;
                        }
                    }
                    Event::ChannelBufferedAmountLow(_) => {
                        // Next loop iteration flushes pending video chunks immediately.
                    }
                    Event::Closed => {
                        break 'outer;
                    }
                    _ => {}
                },
                Err(err) => {
                    debug!(session_id = %meta.session_id, %err, "str0m poll_output error");
                    break 'outer;
                }
            }
        };

        if connected_at.is_none() && tokio::time::Instant::now() >= handshake_deadline {
            debug!(session_id = %meta.session_id, "WebRTC P2P handshake timed out");
            let _ = out_tx.try_send(WebRtcOutboundSignal::Error {
                message: "WebRTC P2P 握手超时".into(),
            });
            break;
        }

        let now_std = Instant::now();
        let sleep_dur = timeout_at
            .saturating_duration_since(now_std)
            .min(Duration::from_millis(250));
        let timer = tokio::time::sleep(sleep_dur);
        tokio::pin!(timer);

        enum SelectOutcome {
            Break,
            Continue,
            Packet(ControlStreamPacket),
        }

        let outcome = {
            let (mut ctrl_rx_opt, mut video_rx_opt) = match local_stream.as_mut() {
                Some(s) => (Some(&mut s.ctrl_rx), Some(&mut s.video_rx)),
                None => (None, None),
            };
            let has_stream = ctrl_rx_opt.is_some();

            tokio::select! {
                biased;
                res = cancel_rx.changed() => {
                    if res.is_err() || *cancel_rx.borrow() {
                        rtc.disconnect();
                        SelectOutcome::Break
                    } else {
                        SelectOutcome::Continue
                    }
                }
                maybe_sig = cmd_rx.recv() => {
                    match maybe_sig {
                        Some(WebRtcSignalInput::RemoteCandidate(raw)) => {
                            let clean = raw.trim().strip_prefix("a=").unwrap_or(raw.trim());
                            if !clean.is_empty() {
                                match Candidate::from_sdp_string(clean) {
                                    Ok(cand) => {
                                        rtc.add_remote_candidate(cand);
                                    }
                                    Err(err) => {
                                        debug!(%err, candidate = %clean, "ignored invalid remote ICE candidate");
                                    }
                                }
                            }
                            SelectOutcome::Continue
                        }
                        Some(WebRtcSignalInput::Close) => {
                            rtc.disconnect();
                            SelectOutcome::Break
                        }
                        None => {
                            // Signal channel may close after P2P is already established; keep session alive!
                            if connected_at.is_none() {
                                SelectOutcome::Break
                            } else {
                                SelectOutcome::Continue
                            }
                        }
                    }
                }
                maybe_udp = udp_rx.recv() => {
                    if let Some((local_addr, src, pkt)) = maybe_udp {
                        if let Ok(recv) = Receive::new(Protocol::Udp, src, local_addr, &pkt) {
                            let input = Input::Receive(Instant::now(), recv);
                            if rtc.accepts(&input) {
                                if let Err(err) = rtc.handle_input(input) {
                                    debug!(session_id = %meta.session_id, %err, "str0m handle_input error");
                                }
                            }
                        }
                        SelectOutcome::Continue
                    } else {
                        SelectOutcome::Break
                    }
                }
                maybe_ev = ev_rx.recv() => {
                    if let Some(ev) = maybe_ev {
                        priority_queue.push_back(OutboundFrame {
                            binary: false,
                            data: ev.to_string().into_bytes(),
                        });
                    }
                    SelectOutcome::Continue
                }
                maybe_ctrl = async {
                    match ctrl_rx_opt.as_mut() {
                        Some(rx) => rx.recv().await,
                        None => std::future::pending().await,
                    }
                }, if has_stream => {
                    match maybe_ctrl {
                        Some(pkt) => SelectOutcome::Packet(pkt),
                        None => SelectOutcome::Continue,
                    }
                }
                maybe_vid = async {
                    match video_rx_opt.as_mut() {
                        Some(rx) => rx.recv().await,
                        None => std::future::pending().await,
                    }
                }, if has_stream => {
                    match maybe_vid {
                        Some(pkt) => SelectOutcome::Packet(pkt),
                        None => SelectOutcome::Continue,
                    }
                }
                _ = &mut timer => {
                    if let Err(err) = rtc.handle_input(Input::Timeout(Instant::now())) {
                        debug!(session_id = %meta.session_id, %err, "str0m timeout error");
                        SelectOutcome::Break
                    } else {
                        SelectOutcome::Continue
                    }
                }
            }
        };

        match outcome {
            SelectOutcome::Break => break 'outer,
            SelectOutcome::Continue => {}
            SelectOutcome::Packet(pkt) => {
                enqueue_stream_packet(
                    pkt,
                    &meta,
                    &active_display_name,
                    &mut rtc,
                    active_channel_id,
                    &mut priority_queue,
                    &mut video_queue,
                    &mut next_msg_id,
                    &mut need_keyframe_recovery,
                    &mut last_recovery_kf_at,
                    local_stream.as_ref(),
                );
            }
        }
    }

    if let Some(stream) = local_stream.take() {
        stream.stop();
    }
    input_task.abort();
    drop(input_worker);
    for t in udp_tasks {
        t.abort();
    }
    let _ = out_tx.try_send(WebRtcOutboundSignal::Closed);
    info!(session_id = %meta.session_id, "WebRTC P2P control host session ended");
}

#[allow(clippy::too_many_arguments)]
fn enqueue_stream_packet(
    pkt: ControlStreamPacket,
    meta: &WebRtcHostMetadata,
    active_display_name: &StdMutex<Option<String>>,
    rtc: &mut Rtc,
    active_channel_id: Option<ChannelId>,
    priority_queue: &mut VecDeque<OutboundFrame>,
    video_queue: &mut VecDeque<OutboundFrame>,
    next_msg_id: &mut u32,
    need_keyframe_recovery: &mut bool,
    last_recovery_kf_at: &mut Instant,
    local_stream: Option<&LocalStreamHandle>,
) {
    let sctp_buffered = active_channel_id
        .and_then(|cid| rtc.channel(cid))
        .map(|mut ch| ch.buffered_amount())
        .unwrap_or(0);

    match pkt {
        ControlStreamPacket::Meta(m) => {
            if let Some(ref disp) = m.display {
                if !disp.trim().is_empty() {
                    if let Ok(mut slot) = active_display_name.lock() {
                        *slot = Some(disp.clone());
                    }
                }
            }
            let meta_msg = json!({
                "type": "meta",
                "assetId": meta.session_id,
                "name": meta.host_name,
                "kind": if matches!(meta.host_platform.as_str(), "android" | "harmonyos") { "phone" } else { "desktop" },
                "platform": meta.host_platform,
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
            priority_queue.push_back(OutboundFrame {
                binary: false,
                data: meta_msg.to_string().into_bytes(),
            });
            if !m.control_state.is_null() || !m.displays.is_null() {
                let ctrl_msg = json!({
                    "type": "control",
                    "controlState": m.control_state,
                    "displays": m.displays,
                });
                priority_queue.push_back(OutboundFrame {
                    binary: false,
                    data: ctrl_msg.to_string().into_bytes(),
                });
            }
        }
        ControlStreamPacket::Video(frame) => {
            let keyframe = frame.keyframe;
            if *need_keyframe_recovery && !keyframe {
                if last_recovery_kf_at.elapsed() >= Duration::from_millis(450) {
                    *last_recovery_kf_at = Instant::now();
                    if let Some(s) = local_stream {
                        s.controller()
                            .send_command(ControlStreamCommand::RequestKeyframe);
                    }
                }
                return;
            }
            let queued_bytes: usize = video_queue.iter().map(|f| f.data.len()).sum();
            let congested = sctp_buffered + queued_bytes > MAX_SCTP_BUFFERED_BYTES
                || video_queue.len() >= MAX_OUTBOUND_VIDEO_CHUNKS;
            if keyframe {
                // Flush stale queued video frames so the fresh IDR presents with minimal latency.
                video_queue.clear();
                *need_keyframe_recovery = false;
            } else if congested {
                *need_keyframe_recovery = true;
                if last_recovery_kf_at.elapsed() >= Duration::from_millis(450) {
                    *last_recovery_kf_at = Instant::now();
                    if let Some(s) = local_stream {
                        s.controller()
                            .send_command(ControlStreamCommand::RequestKeyframe);
                    }
                }
                return;
            }
            let raw = frame.encode_ws_packet();
            let msg_id = *next_msg_id;
            *next_msg_id = next_msg_id.wrapping_add(1).max(1);
            for chunk in encode_webrtc_binary_frames(raw, msg_id) {
                video_queue.push_back(OutboundFrame {
                    binary: true,
                    data: chunk,
                });
            }
        }
        ControlStreamPacket::Refine(frame) => {
            if video_queue.len() > MAX_OUTBOUND_VIDEO_CHUNKS / 2
                || sctp_buffered > MAX_SCTP_BUFFERED_BYTES / 2
            {
                return;
            }
            let raw = frame.encode_ws_packet();
            let msg_id = *next_msg_id;
            *next_msg_id = next_msg_id.wrapping_add(1).max(1);
            for chunk in encode_webrtc_binary_frames(raw, msg_id) {
                video_queue.push_back(OutboundFrame {
                    binary: true,
                    data: chunk,
                });
            }
        }
        ControlStreamPacket::Image(img) => {
            video_queue.clear();
            let msg_id = *next_msg_id;
            *next_msg_id = next_msg_id.wrapping_add(1).max(1);
            for chunk in encode_webrtc_binary_frames(img.data, msg_id) {
                video_queue.push_back(OutboundFrame {
                    binary: true,
                    data: chunk,
                });
            }
        }
        ControlStreamPacket::Audio(audio) => {
            if priority_queue.len() < 48 {
                let raw = audio.encode_ws_packet();
                priority_queue.push_back(OutboundFrame {
                    binary: true,
                    data: raw,
                });
            }
        }
        ControlStreamPacket::Event(ev) => {
            priority_queue.push_back(OutboundFrame {
                binary: false,
                data: ev.to_string().into_bytes(),
            });
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn handle_dc_json_command(
    val: Value,
    local_stream: &mut Option<LocalStreamHandle>,
    active_display_id: &Arc<AtomicI32>,
    active_display_name: &Arc<StdMutex<Option<String>>>,
    input_worker: &Arc<StreamInputWorker>,
    input_tx: &mpsc::Sender<Value>,
    latest_move: &Arc<StdMutex<Option<Value>>>,
    move_notify: &Arc<Notify>,
    ev_tx: &mpsc::Sender<Value>,
    priority_queue: &mut VecDeque<OutboundFrame>,
) {
    let kind = val.get("type").and_then(Value::as_str).unwrap_or("");
    match kind {
        "start" => {
            if let Some(old) = local_stream.take() {
                old.stop();
            }
            let start = parse_stream_start_from_json(&val);
            active_display_id.store(start.display_id.unwrap_or(0).max(0), Ordering::Release);
            if let Ok(mut slot) = active_display_name.lock() {
                *slot = start
                    .display
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("auto"))
                    .map(str::to_owned);
            }
            *local_stream = Some(spawn_local_stream(start));
        }
        "ping" => {
            let pong = if let Some(t) = val.get("t") {
                json!({ "type": "pong", "t": t })
            } else {
                json!({ "type": "pong" })
            };
            priority_queue.push_back(OutboundFrame {
                binary: false,
                data: pong.to_string().into_bytes(),
            });
        }
        "keyframe" => {
            if let Some(s) = local_stream.as_ref() {
                s.controller()
                    .send_command(ControlStreamCommand::RequestKeyframe);
            }
        }
        "refresh" => {
            if let Some(s) = local_stream.as_ref() {
                s.controller().send_command(ControlStreamCommand::Refresh);
            }
        }
        "ack" | "frame_ack" => {
            if let (Some(s), Some(pts_us)) = (
                local_stream.as_ref(),
                val.get("pts_us")
                    .or_else(|| val.get("ptsUs"))
                    .and_then(Value::as_u64),
            ) {
                s.controller().on_frame_ack(pts_us);
            }
        }
        "config" => {
            if let Some(s) = local_stream.as_ref() {
                let next_display_id = val
                    .get("display_id")
                    .or_else(|| val.get("displayId"))
                    .and_then(Value::as_i64)
                    .map(|v| v.max(0) as i32);
                if let Some(did) = next_display_id {
                    active_display_id.store(did, Ordering::Release);
                }
                let bitrate_bps = val
                    .get("bitrate_bps")
                    .and_then(Value::as_u64)
                    .map(|v| v as u32)
                    .or_else(|| {
                        val.get("bitrate_kbps")
                            .and_then(Value::as_u64)
                            .map(|v| (v as u32).saturating_mul(1000))
                    });
                s.controller()
                    .send_command(ControlStreamCommand::Reconfigure {
                        fps: val.get("fps").and_then(Value::as_u64).map(|v| v as u32),
                        bitrate_bps,
                        quality: val.get("quality").and_then(Value::as_u64).map(|v| v as u8),
                        max_edge: val
                            .get("max_edge")
                            .and_then(Value::as_u64)
                            .map(|v| v as u32),
                        display_id: next_display_id,
                        lossless_refine: val.get("lossless_refine").and_then(Value::as_bool),
                    });
            }
        }
        "set_resolution" => {
            if let Some(s) = local_stream.as_ref() {
                let w = val
                    .get("width")
                    .and_then(Value::as_u64)
                    .map(|v| v.clamp(640, 7680) as u16);
                let h = val
                    .get("height")
                    .and_then(Value::as_u64)
                    .map(|v| v.clamp(480, 4320) as u16);
                let scale_percent = val
                    .get("scale_percent")
                    .or_else(|| val.get("scalePercent"))
                    .and_then(Value::as_u64)
                    .map(|v| v.clamp(100, 300) as u16);
                if let (Some(width), Some(height)) = (w, h) {
                    s.controller()
                        .send_command(ControlStreamCommand::SetResolution {
                            width,
                            height,
                            scale_percent,
                        });
                }
            }
        }
        "restore_resolution" => {
            if let Some(s) = local_stream.as_ref() {
                s.controller()
                    .send_command(ControlStreamCommand::RestoreResolution);
            }
        }
        "audio" => {
            if let Some(s) = local_stream.as_ref() {
                let enabled = val.get("enabled").and_then(Value::as_bool).unwrap_or(false);
                s.controller()
                    .send_command(ControlStreamCommand::SetAudio { enabled });
            }
        }
        "input" => {
            let mut input_payload = val.get("payload").cloned().unwrap_or_else(|| val.clone());
            let did = active_display_id.load(Ordering::Acquire);
            if did > 0 {
                if let Some(obj) = input_payload.as_object_mut() {
                    if !obj.contains_key("displayId") && !obj.contains_key("display_id") {
                        obj.insert("displayId".to_owned(), json!(did));
                    }
                }
            } else if let Some(disp) = active_display_name.lock().ok().and_then(|g| g.clone()) {
                if let Some(obj) = input_payload.as_object_mut() {
                    let has_disp = obj
                        .get("display")
                        .and_then(Value::as_str)
                        .is_some_and(|s| !s.trim().is_empty() && !s.eq_ignore_ascii_case("auto"));
                    if !has_disp {
                        obj.insert("display".to_owned(), json!(disp));
                    }
                }
            }
            if let Some(s) = local_stream.as_ref() {
                if s.controller().try_send_fast_input(input_payload.clone()) {
                    return;
                }
            }
            let is_move = is_mouse_move_payload(&input_payload);
            if input_worker.is_native_active() {
                if is_move {
                    input_worker.set_latest_move(input_payload);
                } else {
                    input_worker.push_discrete(input_payload);
                }
            } else if is_move {
                if let Ok(mut slot) = latest_move.lock() {
                    *slot = Some(input_payload);
                }
                move_notify.notify_one();
            } else {
                let _ = input_tx.try_send(input_payload);
            }
        }
        "control" => {
            let ctrl_payload = val.clone();
            let ev_tx_c = ev_tx.clone();
            tokio::spawn(async move {
                match execute_local_action("desktop.control", &ctrl_payload, false).await {
                    Ok(_) => {
                        let st = desktop_status_snapshot().await;
                        let _ = ev_tx_c.try_send(json!({
                            "type": "control",
                            "controlState": st.get("controlState").cloned().unwrap_or(Value::Null),
                            "displays": st.get("displays").cloned().unwrap_or_else(|| json!([])),
                        }));
                    }
                    Err(err) => {
                        let _ = ev_tx_c.try_send(json!({
                            "type": "input_error",
                            "message": err
                        }));
                    }
                }
            });
        }
        "rpc" => {
            let id = val
                .get("id")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            let action = val
                .get("action")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_owned();
            let params = val.get("params").cloned().unwrap_or_else(|| json!({}));
            if !ALLOWED_WEBRTC_RPC_ACTIONS.contains(&action.as_str()) {
                let _ = ev_tx.try_send(json!({
                    "type": "rpc_resp",
                    "id": id,
                    "ok": false,
                    "error": format!("远控会话不支持操作：{action}"),
                }));
                return;
            }
            let ev_tx_c = ev_tx.clone();
            tokio::spawn(async move {
                match execute_local_action(&action, &params, false).await {
                    Ok(result) => {
                        let _ = ev_tx_c.try_send(json!({
                            "type": "rpc_resp",
                            "id": id,
                            "ok": true,
                            "result": result,
                        }));
                    }
                    Err(err) => {
                        let _ = ev_tx_c.try_send(json!({
                            "type": "rpc_resp",
                            "id": id,
                            "ok": false,
                            "error": err,
                        }));
                    }
                }
            });
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use str0m::change::SdpAnswer;

    #[test]
    fn webrtc_binary_chunking_roundtrips_small_and_large_payloads() {
        let small = vec![0x02u8; 256];
        let frames = encode_webrtc_binary_frames(small.clone(), 1);
        assert_eq!(frames.len(), 1);
        assert_eq!(frames[0], small);

        let large: Vec<u8> = (0..40_000).map(|i| (i % 251) as u8).collect();
        let chunks = encode_webrtc_binary_frames(large.clone(), 99);
        assert_eq!(chunks.len(), 3);
        let mut reassembled = Vec::new();
        for (i, ch) in chunks.iter().enumerate() {
            assert_eq!(ch[0], WEBRTC_CHUNK_MAGIC);
            assert_eq!(u32::from_be_bytes([ch[1], ch[2], ch[3], ch[4]]), 99);
            assert_eq!(u16::from_be_bytes([ch[5], ch[6]]) as usize, i);
            assert_eq!(u16::from_be_bytes([ch[7], ch[8]]) as usize, 3);
            reassembled.extend_from_slice(&ch[WEBRTC_CHUNK_HEADER_BYTES..]);
        }
        assert_eq!(reassembled, large);
    }

    #[tokio::test]
    async fn webrtc_p2p_datachannel_handshake_ping_and_device_info_rpc() {
        // Disable external STUN probing in unit test so it runs purely over 127.0.0.1 in <500ms.
        std::env::set_var("ASTMORA_WEBRTC_STUN_SERVERS", "off");

        let client_sock = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let client_addr = client_sock.local_addr().unwrap();
        let crypto = Arc::new(str0m::crypto::from_feature_flags());
        let mut client_rtc = Rtc::builder()
            .set_crypto_provider(crypto)
            .build(Instant::now());
        client_rtc.add_local_candidate(Candidate::host(client_addr, "udp").unwrap());

        let mut changes = client_rtc.sdp_api();
        let client_cid = changes.add_channel("astmora-control".into());
        let (offer, pending) = changes.apply().expect("offer");

        let (_cancel_tx, cancel_rx) = watch::channel(false);
        let (handle, mut out_rx) = spawn_webrtc_control_session(
            offer.to_sdp_string(),
            Vec::new(),
            WebRtcHostMetadata {
                session_id: "cs_test_p2p".into(),
                host_name: "test-pc".into(),
                host_platform: "linux".into(),
            },
            cancel_rx,
            None,
        )
        .await
        .expect("spawn webrtc host");

        let answer_sdp = match out_rx.recv().await.expect("answer signal") {
            WebRtcOutboundSignal::Answer { sdp } => sdp,
            other => panic!("expected Answer, got {other:?}"),
        };
        let answer = SdpAnswer::from_sdp_string(&answer_sdp).expect("parse answer");
        client_rtc
            .sdp_api()
            .accept_answer(pending, answer)
            .expect("accept answer");

        let mut got_transport = false;
        let mut got_pong = false;
        let mut got_rpc = false;
        let mut sent_cmds = false;
        let mut buf = vec![0u8; 2048];
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);

        while tokio::time::Instant::now() < deadline && !(got_transport && got_pong && got_rpc) {
            let timeout = loop {
                match client_rtc.poll_output().expect("poll") {
                    Output::Timeout(t) => break t,
                    Output::Transmit(tx) => {
                        let _ = client_sock.send_to(&tx.contents, tx.destination).await;
                    }
                    Output::Event(Event::ChannelOpen(cid, _)) if cid == client_cid && !sent_cmds => {
                        sent_cmds = true;
                        let mut ch = client_rtc.channel(cid).unwrap();
                        let _ = ch.write(false, br#"{"type":"ping","t":12345}"#);
                        let _ = ch.write(
                            false,
                            br#"{"type":"rpc","id":"r1","action":"device.info","params":{}}"#,
                        );
                    }
                    Output::Event(Event::ChannelData(cd)) if !cd.binary => {
                        let v: Value = serde_json::from_slice(&cd.data).expect("json");
                        match v.get("type").and_then(Value::as_str) {
                            Some("transport") => {
                                assert_eq!(v["path"], "direct");
                                assert_eq!(v["transport"], "webrtc_p2p");
                                got_transport = true;
                            }
                            Some("pong") => {
                                assert_eq!(v["t"], 12345);
                                got_pong = true;
                            }
                            Some("rpc_resp") => {
                                assert_eq!(v["id"], "r1");
                                assert_eq!(v["ok"], true);
                                assert!(v["result"]["platform"].is_string());
                                got_rpc = true;
                            }
                            _ => {}
                        }
                    }
                    _ => {}
                }
            };

            let wait = timeout
                .saturating_duration_since(Instant::now())
                .min(Duration::from_millis(50));
            match tokio::time::timeout(wait, client_sock.recv_from(&mut buf)).await {
                Ok(Ok((n, src))) => {
                    if let Ok(recv) = Receive::new(Protocol::Udp, src, client_addr, &buf[..n]) {
                        let _ = client_rtc.handle_input(Input::Receive(Instant::now(), recv));
                    }
                }
                _ => {
                    let _ = client_rtc.handle_input(Input::Timeout(Instant::now()));
                }
            }
        }

        handle.close().await;
        assert!(got_transport, "expected direct webrtc_p2p transport event");
        assert!(got_pong, "expected direct P2P pong reply");
        assert!(got_rpc, "expected direct P2P device.info rpc reply");
    }
}
