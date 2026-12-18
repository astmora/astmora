use std::{
    collections::HashSet,
    net::SocketAddr,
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

/// Custom `iroh` `AddressLookup` backed strictly by the private `astmora-hub` directory API.
///
/// Filters out local VPN/TUN/overlay/container virtual interface subnets on both publish and
/// resolve so `astmora-mesh` stays strictly independent of co-located overlays such as MoraLink
/// or EasyTier.
#[derive(Clone, Debug)]
pub struct HubAddressLookup {
    hub: Arc<HubClient>,
    runtime: tokio::runtime::Handle,
    default_relay_url: RelayUrl,
    capabilities: Arc<RwLock<DeviceCapabilitiesDto>>,
    overlay_filter: Arc<OverlayFilter>,
    /// The relays this node is allowed to use (the live `RelayMap` content). A Hub answer that
    /// names any other relay is stripped of its relay transport address.
    known_relays: Arc<RwLock<HashSet<RelayUrl>>>,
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
        Self {
            hub,
            runtime,
            default_relay_url,
            capabilities,
            overlay_filter,
            known_relays,
        }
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
        let hub = self.hub.clone();
        let overlay_filter = self.overlay_filter.clone();

        self.runtime.spawn(async move {
            overlay_filter.refresh().await;
            let direct_addrs = overlay_filter.filter_socket_addrs(raw_addrs);
            let req = UpdateEndpointAddrRequest {
                relay_url: relay_url.to_string(),
                direct_addrs,
                capabilities: Some(caps),
            };
            if let Err(err) = hub.publish_addr(&req).await {
                warn!("failed to publish mesh endpoint addr to hub: {err}");
            } else {
                debug!("published mesh endpoint addr to hub");
            }
        });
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
}
