use std::{
    collections::HashSet,
    net::{IpAddr, SocketAddr},
    sync::{Arc, RwLock},
};

use iroh::address_lookup::{AddressLookup, EndpointData, EndpointInfo, Error as LookupError, Item};
use iroh_base::{EndpointAddr, EndpointId, RelayUrl, TransportAddr};
use n0_future::boxed::BoxStream;
use thiserror::Error;
use tracing::{debug, warn};

use crate::{
    hub_client::HubClient,
    net_filter::OverlayFilter,
    proto::{DeviceCapabilitiesDto, UpdateEndpointAddrRequest},
};

pub const HUB_PROVENANCE: &str = "astmora-hub";

/// Returned when a Hub directory answer carries no usable transport address.
#[derive(Debug, Error)]
#[error("hub returned no usable transport address for {endpoint_id}")]
struct NoTransportAddrError {
    endpoint_id: EndpointId,
}

/// Accepts a Hub-provided relay URL only if it is one of the relays this node may use.
///
/// The visible relay set (the Hub's built-in relay, the global edge relays and the relays of the
/// accounts / mesh groups this node belongs to) is exactly what the node's live `RelayMap`
/// contains. A relay URL outside that set is dropped: the node could not dial it anyway, and
/// accepting it would let a compromised or buggy Hub point every peer lookup at an arbitrary
/// third-party relay.
///
/// The comparison uses the canonical relay spelling, so equivalent URLs (`ws://` vs `http://`,
/// a trailing dot, a missing trailing slash) are treated as the same relay.
fn allowed_relay_addr(relay_url: &str, known_relays: &HashSet<RelayUrl>) -> Option<RelayUrl> {
    let parsed = relay_url.parse::<RelayUrl>().ok()?;
    let canonical = parsed.signature_canonical()?;
    let allowed = known_relays
        .iter()
        .filter_map(|known| known.signature_canonical())
        .any(|known| known == canonical);
    if allowed {
        Some(parsed)
    } else {
        None
    }
}

/// Builds the `EndpointAddr` from a Hub answer, rejecting answers without any usable transport
/// address (e.g. an unparsable relay URL and no direct addresses). Returning such an empty
/// `EndpointAddr` as a successful lookup item would make iroh treat an unreachable placeholder as
/// a resolved peer.
///
/// `relay` is the already membership-checked relay of the answer (`None` when the Hub named a
/// relay this node may not use, or none at all).
fn endpoint_addr_from_hub_answer(
    endpoint_id: EndpointId,
    relay: Option<RelayUrl>,
    direct_addrs: Vec<SocketAddr>,
) -> Result<EndpointAddr, NoTransportAddrError> {
    let mut transport_addrs: Vec<TransportAddr> = Vec::new();
    if let Some(relay_url) = relay {
        transport_addrs.push(TransportAddr::Relay(relay_url));
    }
    for ip in direct_addrs {
        transport_addrs.push(TransportAddr::Ip(ip));
    }
    if transport_addrs.is_empty() {
        return Err(NoTransportAddrError { endpoint_id });
    }
    Ok(EndpointAddr::from_parts(endpoint_id, transport_addrs))
}

fn is_loopback_hub_url(url: &url::Url) -> bool {
    match url.host() {
        Some(url::Host::Domain(d)) => d.eq_ignore_ascii_case("localhost"),
        Some(url::Host::Ipv4(v4)) => v4.is_loopback(),
        Some(url::Host::Ipv6(v6)) => v6.is_loopback(),
        None => false,
    }
}

fn filter_direct_addrs_for_publish(
    overlay_filter: &OverlayFilter,
    raw_addrs: impl IntoIterator<Item = SocketAddr>,
    allow_loopback_publish: bool,
    publish_addr_allowlist: Option<&[IpAddr]>,
) -> Vec<SocketAddr> {
    let mut filtered = overlay_filter.filter_socket_addrs(raw_addrs);
    if !allow_loopback_publish {
        filtered.retain(|sa| !sa.ip().to_canonical().is_loopback());
    }
    crate::net_filter::filter_publish_addrs(filtered, publish_addr_allowlist)
}

#[derive(Clone, Debug)]
struct PendingPublish {
    relay_url: RelayUrl,
    raw_addrs: Vec<SocketAddr>,
    caps: DeviceCapabilitiesDto,
    allow_loopback_publish: bool,
    publish_addr_allowlist: Option<Vec<IpAddr>>,
}

#[derive(Debug)]
struct PublishWorkerGuard {
    handle: tokio::task::JoinHandle<()>,
}

impl Drop for PublishWorkerGuard {
    fn drop(&mut self) {
        self.handle.abort();
    }
}

/// Custom `iroh` `AddressLookup` backed strictly by the private `astmora-hub` directory API.
///
/// Filters out local VPN/TUN/overlay/container virtual interface subnets on both publish and
/// resolve so `astmora-mesh` stays strictly independent of co-located overlays such as MoraLink
/// or EasyTier.
#[derive(Clone, Debug)]
pub struct HubAddressLookup {
    hub: Arc<HubClient>,
    default_relay_url: RelayUrl,
    capabilities: Arc<RwLock<DeviceCapabilitiesDto>>,
    overlay_filter: Arc<OverlayFilter>,
    /// The relays this node is allowed to use (the live `RelayMap` content). A Hub answer that
    /// names any other relay is stripped of its relay transport address.
    known_relays: Arc<RwLock<HashSet<RelayUrl>>>,
    publish_addr_allowlist: Option<Vec<IpAddr>>,
    allow_loopback_publish: bool,
    /// Single latest-wins channel serializing publishes so concurrent HTTP updates can never
    /// complete out of order and overwrite newer addresses with stale ones.
    publish_tx: Arc<tokio::sync::watch::Sender<Option<PendingPublish>>>,
    _publish_worker: Arc<PublishWorkerGuard>,
}

impl HubAddressLookup {
    pub fn new(
        hub: Arc<HubClient>,
        runtime: tokio::runtime::Handle,
        default_relay_url: RelayUrl,
        capabilities: Arc<RwLock<DeviceCapabilitiesDto>>,
        overlay_filter: Arc<OverlayFilter>,
        known_relays: Arc<RwLock<HashSet<RelayUrl>>>,
    ) -> Self {
        let allow_loopback_publish = is_loopback_hub_url(hub.hub_url());
        let (publish_tx, mut publish_rx) =
            tokio::sync::watch::channel::<Option<PendingPublish>>(None);
        let hub_worker = hub.clone();
        let overlay_worker = overlay_filter.clone();
        let handle = runtime.spawn(async move {
            while publish_rx.changed().await.is_ok() {
                let pending = publish_rx.borrow_and_update().clone();
                let Some(pending) = pending else {
                    continue;
                };
                overlay_worker.refresh().await;
                let direct_addrs = filter_direct_addrs_for_publish(
                    &overlay_worker,
                    pending.raw_addrs,
                    pending.allow_loopback_publish,
                    pending.publish_addr_allowlist.as_deref(),
                );
                let req = UpdateEndpointAddrRequest {
                    relay_url: pending.relay_url.to_string(),
                    direct_addrs,
                    capabilities: Some(pending.caps),
                };
                if let Err(err) = hub_worker.publish_addr(&req).await {
                    warn!("failed to publish mesh endpoint addr to hub: {err}");
                } else {
                    debug!("published mesh endpoint addr to hub");
                }
            }
        });

        Self {
            hub,
            default_relay_url,
            capabilities,
            overlay_filter,
            known_relays,
            publish_addr_allowlist: None,
            allow_loopback_publish,
            publish_tx: Arc::new(publish_tx),
            _publish_worker: Arc::new(PublishWorkerGuard { handle }),
        }
    }

    pub fn new_with_allowlist(
        hub: Arc<HubClient>,
        runtime: tokio::runtime::Handle,
        default_relay_url: RelayUrl,
        capabilities: Arc<RwLock<DeviceCapabilitiesDto>>,
        overlay_filter: Arc<OverlayFilter>,
        known_relays: Arc<RwLock<HashSet<RelayUrl>>>,
        publish_addr_allowlist: Option<Vec<IpAddr>>,
    ) -> Self {
        Self::new(
            hub,
            runtime,
            default_relay_url,
            capabilities,
            overlay_filter,
            known_relays,
        )
        .with_publish_allowlist(publish_addr_allowlist)
    }

    pub fn with_publish_allowlist(mut self, allowlist: Option<Vec<IpAddr>>) -> Self {
        self.publish_addr_allowlist = allowlist;
        self
    }

    pub fn with_allow_loopback_publish(mut self, allow: bool) -> Self {
        self.allow_loopback_publish = allow;
        self
    }
}

impl AddressLookup for HubAddressLookup {
    fn publish(&self, data: &EndpointData) {
        let relay_url = data
            .relay_urls()
            .next()
            .cloned()
            .unwrap_or_else(|| self.default_relay_url.clone());
        let raw_addrs: Vec<SocketAddr> = data.ip_addrs().copied().collect();
        let caps = self
            .capabilities
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let pending = PendingPublish {
            relay_url,
            raw_addrs,
            caps,
            allow_loopback_publish: self.allow_loopback_publish,
            publish_addr_allowlist: self.publish_addr_allowlist.clone(),
        };
        let _ = self.publish_tx.send(Some(pending));
    }

    fn resolve(&self, endpoint_id: EndpointId) -> Option<BoxStream<Result<Item, LookupError>>> {
        let hub = self.hub.clone();
        let overlay_filter = self.overlay_filter.clone();
        let known_relays = self.known_relays.clone();
        let fut = async move {
            let addr_resp = hub
                .resolve_addr(&endpoint_id.to_string())
                .await
                .map_err(|err| LookupError::from_err(HUB_PROVENANCE, err))?;

            let direct_addrs = overlay_filter.filter_socket_addrs(addr_resp.direct_addrs);
            // Membership check: a relay this node may not use is dropped, so only the direct
            // addresses remain. If there are none, the lookup fails instead of handing iroh an
            // address it must not dial.
            let known_relays = known_relays
                .read()
                .unwrap_or_else(|e| e.into_inner())
                .clone();
            let relay = allowed_relay_addr(&addr_resp.relay_url, &known_relays);
            if relay.is_none() && !addr_resp.relay_url.trim().is_empty() {
                warn!(
                    %endpoint_id,
                    relay = %addr_resp.relay_url,
                    "hub named a relay outside this node's visible relay set; ignoring it"
                );
            }
            let addr = endpoint_addr_from_hub_answer(endpoint_id, relay, direct_addrs).map_err(
                |err| {
                    warn!("{err}");
                    LookupError::from_err(HUB_PROVENANCE, err)
                },
            )?;
            let info = EndpointInfo::from(addr);
            Ok(Item::new(info, HUB_PROVENANCE, None))
        };
        let stream = n0_future::stream::once_future(fut);
        Some(Box::pin(stream))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolve_rejects_hub_answer_without_transport_addrs() {
        let id = crate::identity::DeviceKeypair::generate("disc-test").node_id();

        let err = endpoint_addr_from_hub_answer(id, None, Vec::new())
            .expect_err("an answer with no transport address must be a lookup error");
        assert!(
            err.to_string().contains("no usable transport address"),
            "unexpected error: {err}"
        );

        let addr = endpoint_addr_from_hub_answer(
            id,
            None,
            vec!["192.0.2.10:41641".parse().unwrap()],
        )
        .expect("a direct address must be accepted");
        assert_eq!(addr.addrs.len(), 1);

        let relay = endpoint_addr_from_hub_answer(
            id,
            Some("https://relay.example.com".parse().unwrap()),
            Vec::new(),
        )
        .expect("a parsable relay URL must be accepted");
        assert_eq!(relay.addrs.len(), 1);
    }

    fn relay_set(urls: &[&str]) -> HashSet<RelayUrl> {
        urls.iter()
            .map(|u| u.parse::<RelayUrl>().expect("test relay url"))
            .collect()
    }

    #[test]
    fn hub_relay_url_outside_the_visible_set_is_rejected() {
        let known = relay_set(&["https://relay.astmora.example", "https://edge.example/"]);

        // A relay the node may use is accepted.
        assert!(allowed_relay_addr("https://relay.astmora.example", &known).is_some());
        // Equivalent spellings of the same relay are accepted as well.
        assert!(allowed_relay_addr("https://relay.astmora.example/", &known).is_some());
        assert!(allowed_relay_addr("wss://edge.example", &known).is_some());

        // A relay outside the visible set is rejected.
        assert!(allowed_relay_addr("https://evil.example", &known).is_none());
        // An unparsable relay URL is rejected too.
        assert!(allowed_relay_addr("not a relay url", &known).is_none());
    }

    #[test]
    fn rejected_relay_falls_back_to_the_direct_addresses() {
        let id = crate::identity::DeviceKeypair::generate("disc-relay").node_id();
        let known = relay_set(&["https://relay.astmora.example"]);

        // The Hub names a relay this node may not use: it must not end up in the address.
        let relay = allowed_relay_addr("https://evil.example", &known);
        assert!(relay.is_none());
        let addr = endpoint_addr_from_hub_answer(
            id,
            relay,
            vec!["192.0.2.10:41641".parse().unwrap()],
        )
        .expect("the direct address must still be used");
        assert_eq!(addr.addrs.len(), 1);
        assert!(
            addr.addrs
                .iter()
                .all(|a| matches!(a, TransportAddr::Ip(_))),
            "only the direct address may remain: {:?}",
            addr.addrs
        );

        // Without any direct address the lookup fails instead of dialing the rejected relay.
        let err = endpoint_addr_from_hub_answer(id, None, Vec::new())
            .expect_err("no usable transport address must fail the lookup");
        assert!(err.to_string().contains("no usable transport address"));
    }

    #[test]
    fn filter_direct_addrs_enforces_loopback_and_publish_allowlist() {
        let filter = OverlayFilter::default();
        let raw: Vec<SocketAddr> = vec![
            "127.0.0.1:16880".parse().unwrap(),
            "10.123.45.5:16880".parse().unwrap(),
            "10.0.0.2:16880".parse().unwrap(),
            "198.51.100.20:16880".parse().unwrap(),
        ];

        // Non-loopback hub drops loopback AND overlay addresses.
        let non_loopback = filter_direct_addrs_for_publish(&filter, raw.clone(), false, None);
        assert_eq!(
            non_loopback,
            vec![
                "10.0.0.2:16880".parse::<SocketAddr>().unwrap(),
                "198.51.100.20:16880".parse::<SocketAddr>().unwrap(),
            ]
        );

        // Allowlist further restricts published direct addrs to only the configured IP(s).
        let allow = vec!["198.51.100.20".parse::<IpAddr>().unwrap()];
        let allowlisted =
            filter_direct_addrs_for_publish(&filter, raw, true, Some(&allow));
        assert_eq!(
            allowlisted,
            vec!["198.51.100.20:16880".parse::<SocketAddr>().unwrap()]
        );
    }

    #[tokio::test]
    async fn hub_address_lookup_publish_respects_publish_addr_allowlist() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let server_addr = listener.local_addr().unwrap();
        let (tx, rx) = tokio::sync::oneshot::channel::<UpdateEndpointAddrRequest>();

        let server = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut buf = Vec::new();
            let mut tmp = [0u8; 4096];
            let header_end = loop {
                let n = sock.read(&mut tmp).await.unwrap();
                assert!(n > 0);
                buf.extend_from_slice(&tmp[..n]);
                if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                    break pos + 4;
                }
            };
            let headers = String::from_utf8_lossy(&buf[..header_end]);
            let content_len: usize = headers
                .lines()
                .find_map(|line| {
                    let (k, v) = line.split_once(':')?;
                    if k.trim().eq_ignore_ascii_case("content-length") {
                        v.trim().parse().ok()
                    } else {
                        None
                    }
                })
                .unwrap_or(0);
            while buf.len() < header_end + content_len {
                let n = sock.read(&mut tmp).await.unwrap();
                if n == 0 {
                    break;
                }
                buf.extend_from_slice(&tmp[..n]);
            }
            let body = &buf[header_end..header_end + content_len];
            let parsed: UpdateEndpointAddrRequest = serde_json::from_slice(body).unwrap();
            let resp_body = r#"{"node_id":"n","relay_url":"http://127.0.0.1:16881","direct_addrs":[],"updated_at":"","expires_at":""}"#;
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                resp_body.len(),
                resp_body
            );
            let _ = sock.write_all(resp.as_bytes()).await;
            let _ = tx.send(parsed);
        });

        let kp = crate::identity::DeviceKeypair::generate("disc-publish");
        let hub_url = url::Url::parse(&format!("http://{server_addr}")).unwrap();
        let hub = Arc::new(HubClient::new(hub_url, kp.secret_key).unwrap());
        let relay: RelayUrl = "http://127.0.0.1:16881".parse().unwrap();
        let allow_ip: IpAddr = "198.51.100.42".parse().unwrap();
        let lookup = HubAddressLookup::new(
            hub,
            tokio::runtime::Handle::current(),
            relay.clone(),
            Arc::new(RwLock::new(DeviceCapabilitiesDto::default())),
            Arc::new(OverlayFilter::default()),
            Arc::new(RwLock::new(HashSet::from([relay.clone()]))),
        )
        .with_publish_allowlist(Some(vec![allow_ip]));

        let data = EndpointData::from_iter([
            TransportAddr::Relay(relay),
            TransportAddr::Ip("10.0.0.5:16880".parse().unwrap()),
            TransportAddr::Ip("127.0.0.1:16880".parse().unwrap()),
            TransportAddr::Ip("198.51.100.42:16880".parse().unwrap()),
        ]);
        lookup.publish(&data);

        let published = tokio::time::timeout(std::time::Duration::from_secs(5), rx)
            .await
            .expect("publish should reach mock hub")
            .expect("mock hub should send parsed request");
        assert_eq!(
            published.direct_addrs,
            vec!["198.51.100.42:16880".parse::<SocketAddr>().unwrap()]
        );
        drop(lookup);
        let _ = server.await;
    }
}
