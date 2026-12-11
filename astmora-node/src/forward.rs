use std::{
    net::{IpAddr, Ipv4Addr, SocketAddr},
    sync::{Arc, RwLock},
    time::Duration,
};

use astmora_mesh::{
    handle_mesh_forward_stream, EndpointId, ForwardServerPolicy, ForwardStreamHandler, MeshNode,
    PeerAuthInfo, RecvStream, SendStream, TrafficCounters,
};
use serde::{Deserialize, Serialize};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    net::{TcpListener, TcpStream},
    task::JoinHandle,
};
use tracing::{debug, info, warn};

const MAX_FWD_HEADER_BYTES: usize = 1024;
const TCP_CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

/// An explicit opt-in TCP port forwarding exposure rule configured on a server node.
///
/// By default a node exposes **zero** local ports (fail-closed). Operators explicitly opt in
/// with `--expose 22`, `--expose 127.0.0.1:5432`, or `--expose ssh=127.0.0.1:22`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExposeRule {
    pub alias: Option<String>,
    pub target: SocketAddr,
}

impl ExposeRule {
    /// Parses `--expose` specs:
    /// - `"22"` -> alias `"22"`, target `127.0.0.1:22`
    /// - `"127.0.0.1:5432"` -> alias `None`, target `127.0.0.1:5432`
    /// - `"ssh=22"` -> alias `"ssh"`, target `127.0.0.1:22`
    /// - `"pg=127.0.0.1:5432"` -> alias `"pg"`, target `127.0.0.1:5432`
    pub fn parse(raw: &str) -> Result<Self, String> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Err("empty --expose rule".into());
        }
        if let Some((alias_raw, target_raw)) = trimmed.split_once('=') {
            let alias = alias_raw.trim();
            if alias.is_empty()
                || alias.len() > 64
                || !alias
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_' || b == b'.')
            {
                return Err(format!("invalid expose alias '{alias}'"));
            }
            let target = parse_target_addr(target_raw.trim())?;
            return Ok(Self {
                alias: Some(alias.to_owned()),
                target,
            });
        }
        if let Ok(port) = trimmed.parse::<u16>() {
            if port == 0 {
                return Err("exposed port must be 1..=65535".into());
            }
            return Ok(Self {
                alias: Some(port.to_string()),
                target: SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), port),
            });
        }
        let target = parse_target_addr(trimmed)?;
        Ok(Self {
            alias: None,
            target,
        })
    }

    pub fn matches(&self, requested: &str) -> bool {
        let req = requested.trim();
        if req.is_empty() {
            return false;
        }
        if let Some(ref alias) = self.alias {
            if alias.eq_ignore_ascii_case(req) {
                return true;
            }
        }
        if self.target.to_string() == req {
            return true;
        }
        if self.target.ip().is_loopback() && self.target.port().to_string() == req {
            return true;
        }
        false
    }

    pub fn display_label(&self) -> String {
        match &self.alias {
            Some(a) if a != &self.target.port().to_string() => format!("{a}={}", self.target),
            _ => self.target.to_string(),
        }
    }
}

fn parse_target_addr(raw: &str) -> Result<SocketAddr, String> {
    if let Ok(port) = raw.parse::<u16>() {
        if port == 0 {
            return Err("target port must be 1..=65535".into());
        }
        return Ok(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), port));
    }
    raw.parse::<SocketAddr>()
        .map_err(|e| format!("invalid target socket address '{raw}': {e}"))
}

#[derive(Debug, Serialize, Deserialize)]
struct FwdOpenRequest {
    target: String,
}

#[derive(Debug, Serialize, Deserialize)]
struct FwdOpenResponse {
    ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    error: Option<String>,
}

/// Builds the callee-side `/astmora/fwd/1` QUIC stream handler supporting ONLY `--expose` rules.
///
/// Strictly enforces:
/// 1. `peer_auth.is_trusted_mesh()` (same account or same Mesh group).
/// 2. Explicit match against `rules` (empty rules = deny every forwarding attempt).
pub fn build_forward_handler(rules: Vec<ExposeRule>) -> ForwardStreamHandler {
    let rules = Arc::new(rules);
    Arc::new(move |peer_auth, send, recv| {
        let rules = Arc::clone(&rules);
        Box::pin(async move {
            handle_expose_stream(peer_auth, send, recv, rules, None).await;
        })
    })
}

/// Builds a multiplexed `/astmora/fwd/1` handler that supports BOTH:
/// - Unified `astmora-mesh` length-prefixed Exit Node / Subnet Router / Jump frames (first byte `0x00`),
/// - Legacy `astmora-node --expose` newline-delimited JSON requests (first byte `'{'` / ASCII).
pub fn build_unified_forward_handler(
    rules: Vec<ExposeRule>,
    policy: Arc<RwLock<ForwardServerPolicy>>,
    inbound_counters: Arc<TrafficCounters>,
) -> ForwardStreamHandler {
    let rules = Arc::new(rules);
    Arc::new(move |peer_auth, mut send, mut recv| {
        let rules = Arc::clone(&rules);
        let policy = Arc::clone(&policy);
        let counters = Arc::clone(&inbound_counters);
        Box::pin(async move {
            let mut first = [0u8; 1];
            let read_first =
                tokio::time::timeout(Duration::from_secs(5), recv.read_exact(&mut first)).await;
            let Ok(Ok(())) = read_first else {
                let _ = send.finish();
                return;
            };
            if first[0] == 0x00 {
                handle_mesh_forward_stream(
                    peer_auth,
                    send,
                    recv,
                    policy,
                    counters,
                    Some(first[0]),
                )
                .await;
            } else {
                handle_expose_stream(peer_auth, send, recv, rules, Some(first[0])).await;
            }
        })
    })
}

async fn handle_expose_stream(
    peer_auth: PeerAuthInfo,
    mut send: SendStream,
    recv: RecvStream,
    rules: Arc<Vec<ExposeRule>>,
    first_byte: Option<u8>,
) {
    if !peer_auth.is_trusted_mesh() {
        let _ = write_fwd_response(&mut send, false, Some("untrusted peer")).await;
        let _ = send.finish();
        return;
    }

    let mut reader = BufReader::new(recv);
    let mut header_line = String::new();
    if let Some(b) = first_byte {
        if !b.is_ascii() {
            let _ = write_fwd_response(&mut send, false, Some("invalid forward header")).await;
            let _ = send.finish();
            return;
        }
        header_line.push(b as char);
    }
    if !header_line.ends_with('\n') {
        let remaining = MAX_FWD_HEADER_BYTES.saturating_sub(header_line.len());
        let read_res = tokio::time::timeout(
            Duration::from_secs(5),
            read_bounded_line(&mut reader, &mut header_line, remaining),
        )
        .await;
        let Ok(Ok(n)) = read_res else {
            let _ = write_fwd_response(&mut send, false, Some("invalid forward header")).await;
            let _ = send.finish();
            return;
        };
        if n == 0 && header_line.is_empty() {
            return;
        }
    }

    let req: FwdOpenRequest = match serde_json::from_str(header_line.trim()) {
        Ok(r) => r,
        Err(_) => {
            let _ = write_fwd_response(&mut send, false, Some("malformed forward json")).await;
            let _ = send.finish();
            return;
        }
    };

    let Some(rule) = rules.iter().find(|r| r.matches(&req.target)) else {
        warn!(
            peer = %peer_auth.remote_node_id,
            target = %req.target,
            "denied ALPN_FWD request for non-exposed target"
        );
        let _ = write_fwd_response(
            &mut send,
            false,
            Some(&format!(
                "target '{}' is not exposed by this node",
                req.target
            )),
        )
        .await;
        let _ = send.finish();
        return;
    };

    let tcp = match tokio::time::timeout(TCP_CONNECT_TIMEOUT, TcpStream::connect(rule.target)).await
    {
        Ok(Ok(stream)) => stream,
        Ok(Err(err)) => {
            let _ = write_fwd_response(
                &mut send,
                false,
                Some(&format!("upstream connect {} failed: {err}", rule.target)),
            )
            .await;
            let _ = send.finish();
            return;
        }
        Err(_) => {
            let _ = write_fwd_response(
                &mut send,
                false,
                Some(&format!("upstream connect {} timed out", rule.target)),
            )
            .await;
            let _ = send.finish();
            return;
        }
    };

    let _ = tcp.set_nodelay(true);
    if write_fwd_response(&mut send, true, None).await.is_err() {
        return;
    }

    debug!(
        peer = %peer_auth.remote_node_id,
        target = %rule.target,
        "established encrypted P2P port forward stream"
    );

    let (mut tcp_r, mut tcp_w) = tcp.into_split();
    let c2s = async {
        let res = tokio::io::copy(&mut reader, &mut tcp_w).await;
        let _ = tcp_w.shutdown().await;
        res
    };
    let s2c = async {
        let res = tokio::io::copy(&mut tcp_r, &mut send).await;
        let _ = send.finish();
        res
    };
    let _ = tokio::join!(c2s, s2c);
}

/// Dials a remote Mesh peer over `/astmora/fwd/1` and negotiates forwarding to `target_spec`.
pub async fn dial_forwarded_stream(
    node: &MeshNode,
    peer: EndpointId,
    target_spec: &str,
) -> Result<(SendStream, BufReader<RecvStream>), String> {
    let (mut send, recv) = node
        .open_forward_stream(peer)
        .await
        .map_err(|e| format!("open forward stream to {peer}: {e}"))?;

    let req = FwdOpenRequest {
        target: target_spec.trim().to_owned(),
    };
    let mut line = serde_json::to_string(&req).map_err(|e| format!("encode fwd req: {e}"))?;
    line.push('\n');
    send.write_all(line.as_bytes())
        .await
        .map_err(|e| format!("write fwd header: {e}"))?;

    let mut reader = BufReader::new(recv);
    let mut resp_line = String::new();
    tokio::time::timeout(
        Duration::from_secs(10),
        read_bounded_line(&mut reader, &mut resp_line, MAX_FWD_HEADER_BYTES),
    )
    .await
    .map_err(|_| "forward handshake timed out".to_owned())?
    .map_err(|e| format!("read fwd response: {e}"))?;

    let resp: FwdOpenResponse = serde_json::from_str(resp_line.trim())
        .map_err(|e| format!("invalid fwd response json: {e}"))?;
    if !resp.ok {
        return Err(resp
            .error
            .unwrap_or_else(|| "remote node rejected port forward".to_owned()));
    }
    Ok((send, reader))
}

/// Starts a local TCP listener that forwards every incoming connection over encrypted P2P
/// `/astmora/fwd/1` to `peer`'s exposed `target_spec`.
pub async fn spawn_local_tcp_forwarder(
    node: Arc<MeshNode>,
    peer: EndpointId,
    listen: SocketAddr,
    target_spec: String,
) -> Result<(SocketAddr, JoinHandle<()>), String> {
    let listener = TcpListener::bind(listen)
        .await
        .map_err(|e| format!("bind local forward listener {listen}: {e}"))?;
    let bound = listener
        .local_addr()
        .map_err(|e| format!("read bound listener addr: {e}"))?;

    info!(%bound, %peer, target = %target_spec, "P2P port forwarder listening");

    let handle = tokio::spawn(async move {
        loop {
            let (tcp, client_addr) = match listener.accept().await {
                Ok(pair) => pair,
                Err(err) => {
                    warn!(%err, "local forwarder accept failed");
                    break;
                }
            };
            let _ = tcp.set_nodelay(true);
            let node = Arc::clone(&node);
            let target = target_spec.clone();
            tokio::spawn(async move {
                let (mut quic_send, mut quic_reader) =
                    match dial_forwarded_stream(&node, peer, &target).await {
                        Ok(pair) => pair,
                        Err(err) => {
                            warn!(%client_addr, %peer, %target, %err, "port forward dial failed");
                            return;
                        }
                    };
                let (mut tcp_r, mut tcp_w) = tcp.into_split();
                let up = async {
                    let res = tokio::io::copy(&mut tcp_r, &mut quic_send).await;
                    let _ = quic_send.finish();
                    res
                };
                let down = async {
                    let res = tokio::io::copy(&mut quic_reader, &mut tcp_w).await;
                    let _ = tcp_w.shutdown().await;
                    res
                };
                let _ = tokio::join!(up, down);
            });
        }
    });

    Ok((bound, handle))
}

async fn write_fwd_response(
    send: &mut SendStream,
    ok: bool,
    error: Option<&str>,
) -> Result<(), std::io::Error> {
    let resp = FwdOpenResponse {
        ok,
        error: error.map(str::to_owned),
    };
    let mut line = serde_json::to_string(&resp).unwrap_or_else(|_| "{\"ok\":false}".to_owned());
    line.push('\n');
    send.write_all(line.as_bytes())
        .await
        .map_err(|e| std::io::Error::other(e.to_string()))
}

async fn read_bounded_line<R: tokio::io::AsyncBufRead + Unpin>(
    reader: &mut R,
    out: &mut String,
    max_bytes: usize,
) -> Result<usize, std::io::Error> {
    let mut buf = Vec::with_capacity(128);
    loop {
        let avail = reader.fill_buf().await?;
        if avail.is_empty() {
            break;
        }
        if let Some(pos) = avail.iter().position(|&b| b == b'\n') {
            let take = pos + 1;
            if buf.len() + take > max_bytes {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    "forward header exceeds max length",
                ));
            }
            buf.extend_from_slice(&avail[..take]);
            reader.consume(take);
            break;
        } else {
            let take = avail.len();
            if buf.len() + take > max_bytes {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    "forward header exceeds max length",
                ));
            }
            buf.extend_from_slice(avail);
            reader.consume(take);
        }
    }
    let len = buf.len();
    let s = String::from_utf8(buf)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    out.push_str(&s);
    Ok(len)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expose_rule_parses_and_matches_variants() {
        let r1 = ExposeRule::parse("22").unwrap();
        assert_eq!(r1.target, "127.0.0.1:22".parse().unwrap());
        assert!(r1.matches("22"));
        assert!(r1.matches("127.0.0.1:22"));
        assert!(!r1.matches("23"));

        let r2 = ExposeRule::parse("pg=127.0.0.1:5432").unwrap();
        assert_eq!(r2.alias.as_deref(), Some("pg"));
        assert!(r2.matches("pg"));
        assert!(r2.matches("PG"));
        assert!(r2.matches("5432"));
        assert!(r2.matches("127.0.0.1:5432"));
        assert!(!r2.matches("3306"));

        let r3 = ExposeRule::parse("ssh=2222").unwrap();
        assert_eq!(r3.target, "127.0.0.1:2222".parse().unwrap());
        assert!(r3.matches("ssh"));
        assert!(r3.matches("2222"));

        assert!(ExposeRule::parse("0").is_err());
        assert!(ExposeRule::parse("bad alias=22").is_err());
        assert!(ExposeRule::parse("not-an-addr").is_err());
    }
}
