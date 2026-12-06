//! LAN host auto-discovery responder.
//!
//! Mobile / desktop clients broadcast a tiny UDP probe (`ASTMORA_DISCOVER_V1`) to
//! [`DEFAULT_DISCOVERY_PORT`] on the local network; every reachable daemon answers with a
//! sanitized identity payload (daemon id, display name, HTTP port, auth requirement). The client
//! combines the sender IP with the advertised port to build the HTTP base URL, so no secrets or
//! workspace paths are ever exposed here.
//!
//! Environment overrides:
//! - `ASTMORA_LAN_DISCOVERY=0|false|off` disables the responder.
//! - `ASTMORA_DISCOVERY_PORT=<u16>` changes the UDP port (clients must match).

use std::{
    net::{IpAddr, Ipv4Addr, SocketAddr},
    sync::Arc,
};

use serde::Serialize;
use tokio::{net::UdpSocket, task::JoinHandle};

use crate::daemon::DaemonManager;

pub const DEFAULT_DISCOVERY_PORT: u16 = 47820;
pub const DISCOVERY_PROBE: &[u8] = b"ASTMORA_DISCOVER_V1";
pub const DISCOVERY_SERVICE: &str = "astmora";

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct DiscoveryReply {
    pub service: String,
    pub proto: u8,
    pub daemon_id: String,
    pub name: String,
    pub port: u16,
    pub version: String,
    pub os: String,
    pub arch: String,
    pub require_remote_auth: bool,
    /// Available ACP agent ids on this host, so phones can match shared-ACP compute to hosts.
    #[serde(default)]
    pub acp_agents: Vec<String>,
}

/// Lists available ACP agent ids at reply time (kept as a closure so this module stays decoupled
/// from the LLM hub).
pub type AcpLister = Arc<dyn Fn() -> Vec<String> + Send + Sync>;

/// Returns true when the payload is a valid discovery probe (tolerates trailing whitespace / NUL).
pub fn is_discovery_probe(payload: &[u8]) -> bool {
    let trimmed: &[u8] = {
        let mut end = payload.len();
        while end > 0 && matches!(payload[end - 1], b'\0' | b'\n' | b'\r' | b' ' | b'\t') {
            end -= 1;
        }
        &payload[..end]
    };
    trimmed == DISCOVERY_PROBE
}

fn discovery_enabled() -> bool {
    !matches!(
        std::env::var("ASTMORA_LAN_DISCOVERY")
            .unwrap_or_default()
            .trim()
            .to_ascii_lowercase()
            .as_str(),
        "0" | "false" | "off" | "no"
    )
}

fn discovery_port() -> u16 {
    std::env::var("ASTMORA_DISCOVERY_PORT")
        .ok()
        .and_then(|v| v.trim().parse::<u16>().ok())
        .filter(|p| *p != 0)
        .unwrap_or(DEFAULT_DISCOVERY_PORT)
}

pub fn build_reply(daemon: &DaemonManager, acp_agents: Vec<String>) -> DiscoveryReply {
    let info = daemon.info_view(&[], false, Vec::new());
    DiscoveryReply {
        service: DISCOVERY_SERVICE.to_owned(),
        proto: 1,
        daemon_id: info.daemon_id,
        name: info.name,
        port: info.port,
        version: info.version,
        os: info.os,
        arch: info.arch,
        require_remote_auth: info.require_remote_auth,
        acp_agents,
    }
}

/// Spawn the UDP responder. Skipped when the HTTP server only listens on loopback (not reachable
/// from the LAN anyway), when disabled via env, or when the UDP port is already taken.
pub async fn spawn_responder(
    daemon: DaemonManager,
    http_bind: SocketAddr,
    acp_lister: AcpLister,
) -> Option<JoinHandle<()>> {
    if !discovery_enabled() || http_bind.ip().is_loopback() {
        return None;
    }
    let port = discovery_port();
    let listen_ip = match http_bind.ip() {
        IpAddr::V4(ip) => IpAddr::V4(ip),
        // Broadcast discovery is IPv4-only; a `[::]` bind still accepts IPv4 HTTP on most hosts.
        IpAddr::V6(_) => IpAddr::V4(Ipv4Addr::UNSPECIFIED),
    };
    let socket = match UdpSocket::bind(SocketAddr::new(listen_ip, port)).await {
        Ok(sock) => sock,
        Err(err) => {
            tracing::warn!(%err, port, "LAN discovery responder disabled: UDP bind failed");
            return None;
        }
    };
    tracing::info!(port, "LAN host discovery responder listening");
    Some(tokio::spawn(async move {
        let mut buf = [0u8; 256];
        loop {
            let (len, peer) = match socket.recv_from(&mut buf).await {
                Ok(v) => v,
                Err(err) => {
                    tracing::debug!(%err, "LAN discovery recv failed");
                    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
                    continue;
                }
            };
            if !is_discovery_probe(&buf[..len]) {
                continue;
            }
            let reply = build_reply(&daemon, acp_lister());
            let Ok(bytes) = serde_json::to_vec(&reply) else {
                continue;
            };
            if let Err(err) = socket.send_to(&bytes, peer).await {
                tracing::debug!(%err, %peer, "LAN discovery reply failed");
            }
        }
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn probe_matching_is_strict_but_tolerates_trailing_whitespace() {
        assert!(is_discovery_probe(b"ASTMORA_DISCOVER_V1"));
        assert!(is_discovery_probe(b"ASTMORA_DISCOVER_V1\n"));
        assert!(is_discovery_probe(b"ASTMORA_DISCOVER_V1\0"));
        assert!(!is_discovery_probe(b"ASTMORA_DISCOVER_V2"));
        assert!(!is_discovery_probe(b"hello"));
        assert!(!is_discovery_probe(b""));
    }

    #[test]
    fn reply_serializes_without_secrets() {
        let reply = DiscoveryReply {
            service: DISCOVERY_SERVICE.to_owned(),
            proto: 1,
            daemon_id: "d-1".into(),
            name: "My PC".into(),
            port: 8000,
            version: "0.1.0".into(),
            os: "linux".into(),
            arch: "x86_64".into(),
            require_remote_auth: true,
            acp_agents: vec!["claude".into()],
        };
        let v = serde_json::to_value(&reply).unwrap();
        assert_eq!(v["service"], "astmora");
        assert_eq!(v["port"], 8000);
        assert_eq!(v["acp_agents"][0], "claude");
        assert!(v.get("workspace_root").is_none());
        assert!(v.get("token").is_none());
    }
}
