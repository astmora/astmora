use std::{
    net::{IpAddr, Ipv4Addr},
    sync::{Arc, RwLock},
    time::Duration,
};

use astmora_mesh::{
    proto::{
        sign_http_request, HubBellEvent, HubNetConfig, PeerRelation,
        DEFAULT_PERSONAL_MESH_DOMAIN_SUFFIX, HEADER_HUB_KEY, HEADER_NODE_ID, HEADER_NONCE,
        HEADER_SIGNATURE, HEADER_TIMESTAMP,
    },
    EndpointId, ExitProxyRouter, MeshDnsResolver, MeshNode, MeshTunHandle, SecretKey, Url,
};
use chrono::Utc;
use uuid::Uuid;
use futures::StreamExt;
use tokio::sync::watch;
use tokio_tungstenite::{
    connect_async,
    tungstenite::{client::IntoClientRequest, Message as WsMsg},
};
use tracing::{debug, info, warn};

#[cfg(feature = "remote-control")]
use crate::control_host::StandaloneNodeControlState;

pub struct BellTaskParams {
    pub hub_url: Url,
    pub secret_key: SecretKey,
    pub local_node_id: String,
    pub access_key: Option<String>,
    pub node: Arc<MeshNode>,
    pub tun: Option<Arc<MeshTunHandle>>,
    pub dns_resolver: Option<Arc<MeshDnsResolver>>,
    pub dns_router: Option<Arc<RwLock<ExitProxyRouter>>>,
    pub dns_bound_ip: Option<IpAddr>,
    pub hubnet_allow_inbound: bool,
    #[cfg(feature = "remote-control")]
    pub control_state: Option<Arc<StandaloneNodeControlState>>,
    pub shutdown_rx: watch::Receiver<bool>,
}

/// Returns `true` on Linux when `systemd-resolved` is active and `resolvectl` can register
/// interface-scoped split-DNS routing domains (`~astmora`, `~mora`).
pub fn is_systemd_resolved_active() -> bool {
    #[cfg(target_os = "linux")]
    {
        std::process::Command::new("resolvectl")
            .arg("status")
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
    }
    #[cfg(not(target_os = "linux"))]
    {
        false
    }
}

/// Best-effort registers split-DNS routing domains (`~astmora` and optionally `~<hubnet_suffix>`)
/// on the TUN interface via `resolvectl`, leaving all regular system DNS untouched.
pub fn configure_systemd_resolved_split_dns(
    if_name: &str,
    dns_ip: IpAddr,
    hubnet: &HubNetConfig,
) {
    #[cfg(target_os = "linux")]
    {
        let dns_str = dns_ip.to_string();
        let _ = std::process::Command::new("resolvectl")
            .args(["dns", if_name, &dns_str])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status();
        let mut domains = vec![format!("~{DEFAULT_PERSONAL_MESH_DOMAIN_SUFFIX}")];
        let hubnet_suffix = hubnet.domain_suffix.trim().to_ascii_lowercase();
        if hubnet.enabled && !hubnet_suffix.is_empty() {
            domains.push(format!("~{hubnet_suffix}"));
        }
        let mut cmd = std::process::Command::new("resolvectl");
        cmd.arg("domain").arg(if_name);
        for d in &domains {
            cmd.arg(d);
        }
        let _ = cmd
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status();
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (if_name, dns_ip, hubnet);
    }
}

const TUN_PEER_RECONCILE_INTERVAL: Duration = Duration::from_secs(60);

pub fn spawn_hub_bell_loop(params: BellTaskParams) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let params = Arc::new(params);

        // Periodic TUN peer reconciliation: even if a Hub Bell WS event is missed during a
        // Hub restart or network blip, the L3 TUN routing/source-validation table self-heals
        // within 60s instead of permanently dropping newly joined peers (`expected_src=None`).
        let reconcile_task = if params.tun.is_some() {
            let p = Arc::clone(&params);
            let mut rx = params.shutdown_rx.clone();
            Some(tokio::spawn(async move {
                let mut ticker = tokio::time::interval_at(
                    tokio::time::Instant::now() + TUN_PEER_RECONCILE_INTERVAL,
                    TUN_PEER_RECONCILE_INTERVAL,
                );
                ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
                loop {
                    tokio::select! {
                        biased;
                        _ = wait_shutdown(&mut rx) => break,
                        _ = ticker.tick() => {
                            sync_tun_peers_if_active(&p).await;
                        }
                    }
                }
            }))
        } else {
            None
        };

        let mut shutdown_rx = params.shutdown_rx.clone();
        let mut backoff_secs = 1u64;
        let mut ever_connected = false;

        loop {
            if *shutdown_rx.borrow() {
                break;
            }
            let ws_url = match build_events_ws_url(&params.hub_url) {
                Ok(u) => u,
                Err(err) => {
                    warn!(%err, "invalid hub url for bell ws");
                    break;
                }
            };
            let nonce = Uuid::new_v4().simple().to_string();
            let signed = sign_http_request(
                &params.secret_key,
                "GET",
                "/api/v1/events",
                Utc::now().timestamp(),
                &nonce,
                &[],
            );
            let mut req = match ws_url.into_client_request() {
                Ok(r) => r,
                Err(err) => {
                    warn!(%err, "failed to construct bell ws request");
                    break;
                }
            };
            let headers = req.headers_mut();
            if let Ok(v) = signed.node_id.parse() {
                headers.insert(HEADER_NODE_ID, v);
            }
            if let Ok(v) = signed.timestamp.to_string().parse() {
                headers.insert(HEADER_TIMESTAMP, v);
            }
            if let Ok(v) = signed.nonce.parse() {
                headers.insert(HEADER_NONCE, v);
            }
            if let Ok(v) = signed.signature.parse() {
                headers.insert(HEADER_SIGNATURE, v);
            }
            if let Some(ref key) = params.access_key {
                if let Ok(v) = key.parse() {
                    headers.insert(HEADER_HUB_KEY, v);
                }
            }

            let connect_res = tokio::select! {
                biased;
                _ = wait_shutdown(&mut shutdown_rx) => break,
                res = connect_async(req) => res,
            };

            match connect_res {
                Ok((ws, _)) => {
                    backoff_secs = 1;
                    let is_reconnect = ever_connected;
                    ever_connected = true;
                    if is_reconnect {
                        info!("reconnected to Astmora Hub bell websocket; catching up peer/relay/TUN state");
                        if let Err(err) = params.node.sync_authorizations().await {
                            warn!(%err, "failed to sync authorizations after bell reconnect");
                        }
                        if let Err(err) = params.node.sync_relays().await {
                            debug!(%err, "failed to sync relays after bell reconnect");
                        }
                        sync_tun_peers_if_active(&params).await;
                    } else {
                        debug!("connected to Astmora Hub real-time bell websocket");
                        if params.tun.as_ref().is_some_and(|t| t.status().peer_count == 0) {
                            sync_tun_peers_if_active(&params).await;
                        }
                    }
                    let (_, mut rx) = ws.split();
                    loop {
                        let next_msg = tokio::select! {
                            biased;
                            _ = wait_shutdown(&mut shutdown_rx) => {
                                if let Some(t) = reconcile_task {
                                    t.abort();
                                }
                                return;
                            }
                            msg = rx.next() => msg,
                        };
                        match next_msg {
                            Some(Ok(WsMsg::Text(txt))) => {
                                if let Ok(ev) = serde_json::from_str::<HubBellEvent>(&txt) {
                                    handle_bell_event(&params, ev).await;
                                }
                            }
                            Some(Ok(WsMsg::Ping(_))) | Some(Ok(WsMsg::Pong(_))) => {}
                            Some(Ok(WsMsg::Close(_))) | None => {
                                debug!("hub bell websocket closed; will reconnect");
                                break;
                            }
                            Some(Err(err)) => {
                                debug!(%err, "hub bell websocket error; will reconnect");
                                break;
                            }
                            _ => {}
                        }
                    }
                }
                Err(err) => {
                    debug!(%err, backoff_secs, "hub bell websocket connect failed");
                }
            }

            tokio::select! {
                biased;
                _ = wait_shutdown(&mut shutdown_rx) => break,
                _ = tokio::time::sleep(Duration::from_secs(backoff_secs)) => {}
            }
            backoff_secs = (backoff_secs * 2).min(15);
        }

        if let Some(t) = reconcile_task {
            t.abort();
        }
    })
}

async fn handle_bell_event(params: &BellTaskParams, ev: HubBellEvent) {
    match ev {
        HubBellEvent::MeshGroupChanged { group_id, reason } => {
            if reason == "mesh_ip_updated" || reason == "mesh_ip_compacted" {
                info!(%group_id, %reason, "mesh IP mapping changed on Hub; refreshing peer list and TUN routes");
                if let Err(err) = params.node.sync_authorizations().await {
                    warn!(%err, "failed to sync authorizations after mesh IP change");
                }
                sync_tun_peers_if_active(params).await;
            } else {
                info!(%group_id, %reason, "mesh group membership changed; syncing peer authorizations and relays");
                if let Err(err) = params.node.sync_authorizations().await {
                    warn!(%err, "failed to sync authorizations after mesh group change");
                }
                if let Err(err) = params.node.sync_relays().await {
                    debug!(%err, "failed to sync relays after mesh group change");
                }
                sync_tun_peers_if_active(params).await;
            }
        }
        HubBellEvent::RelaysChanged { reason } => {
            info!(%reason, "Hub relay map changed; syncing live RelayMap");
            if let Err(err) = params.node.sync_relays().await {
                warn!(%err, "failed to sync relays after RelaysChanged bell");
            }
            if reason == "mesh_ip_updated" || reason == "mesh_ip_compacted" {
                sync_tun_peers_if_active(params).await;
            }
        }
        HubBellEvent::DeviceRevoked { node_id } => {
            if node_id == params.local_node_id {
                warn!("this node was revoked on the Hub; dropping active peer connections");
            }
            let _ = params.node.sync_authorizations().await;
            sync_tun_peers_if_active(params).await;
        }
        #[cfg(feature = "remote-control")]
        HubBellEvent::ControlInviteRotated {
            kind,
            version,
            reason,
        } => {
            if let Some(ref ctrl) = params.control_state {
                info!(?kind, version, %reason, "remote control invite rotated on Hub");
                if let Ok(invites) = params.node.hub_client().get_control_invites().await {
                    if let Some(ref perm) = invites.permanent {
                        let kicked = ctrl.sync_permanent_policy(perm.version, perm.enabled);
                        for peer_str in kicked {
                            if let Ok(ep) = peer_str.parse() {
                                params.node.disconnect_ticket_peer(ep);
                            }
                        }
                    }
                    crate::control_host::log_rotated_invite(&params.secret_key, kind, &invites);
                }
            }
        }
        #[cfg(feature = "remote-control")]
        HubBellEvent::ControlSessionRevoked { session_id, reason } => {
            if let Some(ref ctrl) = params.control_state {
                info!(%session_id, %reason, "remote control session revoked");
                if let Some(controller_id) = ctrl.revoke_session(&session_id) {
                    if let Ok(ep) = controller_id.parse() {
                        params.node.disconnect_ticket_peer(ep);
                    }
                }
            }
        }
        #[cfg(feature = "remote-control")]
        HubBellEvent::WebRtcSignal {
            session_id,
            signal_id,
            kind,
            sdp,
            candidate,
            ticket,
            ice_servers,
        } => {
            if let Some(ref ctrl) = params.control_state {
                let ctrl = Arc::clone(ctrl);
                let hub = params.node.hub_client().clone();
                tokio::spawn(async move {
                    match kind.as_str() {
                        "offer" => {
                            let Some(offer_sdp) = sdp else {
                                return;
                            };
                            let Some(ticket) = ticket else {
                                let _ = hub
                                    .send_control_webrtc_signal(
                                        &astmora_mesh::ControlWebRtcSignalRequest {
                                            session_id,
                                            signal_id,
                                            kind: "error".into(),
                                            sdp: None,
                                            candidate: None,
                                            error: Some("缺少远控票据".into()),
                                        },
                                    )
                                    .await;
                                return;
                            };
                            let (guard, cancel_rx) = match ctrl.verify_webrtc_offer(&ticket) {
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
                            let on_connected: Option<
                                Box<dyn FnOnce() -> Result<(), String> + Send>,
                            > = if ticket.payload.invite_kind
                                == astmora_mesh::ControlInviteKind::OneTime
                            {
                                let ctrl_c = Arc::clone(&ctrl);
                                let sid_c = ticket.payload.session_id.clone();
                                let exp_c = ticket.payload.expires_at;
                                Some(Box::new(move || ctrl_c.mark_onetime_consumed(&sid_c, exp_c)))
                            } else {
                                None
                            };
                            let meta = astmora_control::webrtc_host::WebRtcHostMetadata {
                                session_id: session_id.clone(),
                                host_name: std::env::var("HOSTNAME")
                                    .or_else(|_| std::env::var("COMPUTERNAME"))
                                    .unwrap_or_else(|_| "astmora-node".to_owned()),
                                host_platform: astmora_control::host_platform().to_owned(),
                            };
                            match astmora_control::webrtc_host::spawn_webrtc_control_session(
                                offer_sdp,
                                ice_servers,
                                meta,
                                cancel_rx,
                                on_connected,
                            )
                            .await
                            {
                                Ok((handle, mut out_rx)) => {
                                    ctrl.insert_webrtc_handle(signal_id.clone(), handle);
                                    let _guard = guard;
                                    while let Some(sig) = out_rx.recv().await {
                                        let req = match sig {
                                            astmora_control::webrtc_host::WebRtcOutboundSignal::Answer { sdp } => {
                                                astmora_mesh::ControlWebRtcSignalRequest {
                                                    session_id: session_id.clone(),
                                                    signal_id: signal_id.clone(),
                                                    kind: "answer".into(),
                                                    sdp: Some(sdp),
                                                    candidate: None,
                                                    error: None,
                                                }
                                            }
                                            astmora_control::webrtc_host::WebRtcOutboundSignal::Candidate { candidate } => {
                                                astmora_mesh::ControlWebRtcSignalRequest {
                                                    session_id: session_id.clone(),
                                                    signal_id: signal_id.clone(),
                                                    kind: "candidate".into(),
                                                    sdp: None,
                                                    candidate: Some(candidate),
                                                    error: None,
                                                }
                                            }
                                            astmora_control::webrtc_host::WebRtcOutboundSignal::Error { message } => {
                                                astmora_mesh::ControlWebRtcSignalRequest {
                                                    session_id: session_id.clone(),
                                                    signal_id: signal_id.clone(),
                                                    kind: "error".into(),
                                                    sdp: None,
                                                    candidate: None,
                                                    error: Some(message),
                                                }
                                            }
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
                                    ctrl.remove_webrtc_handle(&signal_id);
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
                            if let (Some(cand), Some(handle)) =
                                (candidate, ctrl.get_webrtc_handle(&signal_id))
                            {
                                let _ = handle.add_remote_candidate(cand).await;
                            }
                        }
                        "close" => {
                            if let Some(handle) = ctrl.remove_webrtc_handle(&signal_id) {
                                handle.close().await;
                            }
                        }
                        _ => {}
                    }
                });
            }
        }
        _ => {}
    }
}

async fn sync_tun_peers_if_active(params: &BellTaskParams) {
    let Some(ref tun) = params.tun else {
        return;
    };
    let prev_count = tun.status().peer_count;
    if let Ok(info) = params.node.hub_client().hub_info().await {
        tun.set_hubnet_policy(info.hubnet.enabled, params.hubnet_allow_inbound)
            .await;
        if let Some(ref dns) = params.dns_resolver {
            dns.set_hubnet_config(info.hubnet.clone());
        }
        if let Some(dns_ip) = params.dns_bound_ip {
            configure_systemd_resolved_split_dns(tun.interface_name(), dns_ip, &info.hubnet);
        }
    }
    let resp = match params.node.hub_client().list_nodes().await {
        Ok(r) => r,
        Err(err) => {
            debug!(%err, "failed to list nodes from Hub while refreshing TUN peer table");
            return;
        }
    };
    let mut peers: Vec<(EndpointId, Ipv4Addr)> = Vec::new();
    let mut peer_domains: Vec<(String, Ipv4Addr)> = Vec::new();
    let mut peer_names = std::collections::HashMap::new();
    for n in resp.nodes {
        if n.node_id == params.local_node_id {
            if let Some(ref dns) = params.dns_resolver {
                let self_ip = n.mesh_ip.as_deref().and_then(|s| s.parse::<Ipv4Addr>().ok());
                dns.set_self_record(Some(n.name.clone()), self_ip);
                dns.set_self_domain(n.mesh_domain.clone(), self_ip);
            }
            continue;
        }
        if !matches!(n.relation, PeerRelation::SelfAccount | PeerRelation::MeshGroup) {
            continue;
        }
        let Some(ep) = n.node_id.parse::<EndpointId>().ok() else {
            continue;
        };
        let Some(ip) = n.mesh_ip.as_deref().and_then(|s| s.parse::<Ipv4Addr>().ok()) else {
            continue;
        };
        peers.push((ep, ip));
        let name_lc = n.name.trim().to_ascii_lowercase();
        if !name_lc.is_empty() {
            peer_names.insert(name_lc, ep);
        }
        if let Some(dom) = n
            .mesh_domain
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            peer_domains.push((dom.to_ascii_lowercase(), ip));
        }
    }
    tun.update_peers(&peers).await;
    if let Some(ref dns) = params.dns_resolver {
        dns.update_peers(&peers);
        dns.update_peer_domains(&peer_domains);
    }
    if let Some(ref router) = params.dns_router {
        if let Ok(mut guard) = router.write() {
            guard.peer_names = peer_names;
        }
    }
    let next_count = tun.status().peer_count;
    if next_count != prev_count {
        info!(
            prev_peers = prev_count,
            next_peers = next_count,
            "updated L3 TUN peer routing table from Hub"
        );
    }
}

async fn wait_shutdown(rx: &mut watch::Receiver<bool>) {
    while !*rx.borrow() {
        if rx.changed().await.is_err() {
            break;
        }
    }
}

fn build_events_ws_url(hub_url: &Url) -> Result<String, String> {
    let mut u = hub_url.clone();
    let scheme = match u.scheme() {
        "https" => "wss",
        "http" => "ws",
        other => return Err(format!("unsupported hub scheme: {other}")),
    };
    u.set_scheme(scheme)
        .map_err(|_| "failed setting ws scheme".to_owned())?;
    u.set_path("/api/v1/events");
    u.set_query(None);
    u.set_fragment(None);
    Ok(u.to_string())
}
