use std::{net::Ipv4Addr, sync::Arc, time::Duration};

use astmora_mesh::{
    proto::{
        sign_http_request, HubBellEvent, PeerRelation, HEADER_HUB_KEY, HEADER_NODE_ID,
        HEADER_NONCE, HEADER_SIGNATURE, HEADER_TIMESTAMP,
    },
    EndpointId, MeshNode, MeshTunHandle, SecretKey, Url,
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
    #[cfg(feature = "remote-control")]
    pub control_state: Option<Arc<StandaloneNodeControlState>>,
    pub shutdown_rx: watch::Receiver<bool>,
}

pub fn spawn_hub_bell_loop(params: BellTaskParams) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let mut shutdown_rx = params.shutdown_rx.clone();
        let mut backoff_secs = 1u64;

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
                    debug!("connected to Astmora Hub real-time bell websocket");
                    let (_, mut rx) = ws.split();
                    loop {
                        let next_msg = tokio::select! {
                            biased;
                            _ = wait_shutdown(&mut shutdown_rx) => return,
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
        _ => {}
    }
}

async fn sync_tun_peers_if_active(params: &BellTaskParams) {
    let Some(ref tun) = params.tun else {
        return;
    };
    let Ok(resp) = params.node.hub_client().list_nodes().await else {
        return;
    };
    let peers: Vec<(EndpointId, Ipv4Addr)> = resp
        .nodes
        .into_iter()
        .filter(|n| {
            n.node_id != params.local_node_id
                && matches!(n.relation, PeerRelation::SelfAccount | PeerRelation::MeshGroup)
        })
        .filter_map(|n| {
            let ep = n.node_id.parse::<EndpointId>().ok()?;
            let ip = n.mesh_ip.as_deref()?.parse::<Ipv4Addr>().ok()?;
            Some((ep, ip))
        })
        .collect();
    tun.update_peers(&peers).await;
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
