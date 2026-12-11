use std::{
    net::SocketAddr,
    sync::{Arc, RwLock},
};

use iroh::address_lookup::{AddressLookup, EndpointData, EndpointInfo, Error as LookupError, Item};
use iroh_base::{EndpointAddr, EndpointId, RelayUrl, TransportAddr};
use n0_future::boxed::BoxStream;
use tracing::{debug, warn};

use crate::{
    hub_client::HubClient,
    net_filter::OverlayFilter,
    proto::{DeviceCapabilitiesDto, UpdateEndpointAddrRequest},
};

pub const HUB_PROVENANCE: &str = "astmora-hub";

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
}

impl HubAddressLookup {
    pub fn new(
        hub: Arc<HubClient>,
        runtime: tokio::runtime::Handle,
        default_relay_url: RelayUrl,
        capabilities: Arc<RwLock<DeviceCapabilitiesDto>>,
        overlay_filter: Arc<OverlayFilter>,
    ) -> Self {
        Self {
            hub,
            runtime,
            default_relay_url,
            capabilities,
            overlay_filter,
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
        let fut = async move {
            let addr_resp = hub
                .resolve_addr(&endpoint_id.to_string())
                .await
                .map_err(|err| LookupError::from_err(HUB_PROVENANCE, err))?;

            let mut transport_addrs: Vec<TransportAddr> = Vec::new();
            if let Ok(relay_url) = addr_resp.relay_url.parse::<RelayUrl>() {
                transport_addrs.push(TransportAddr::Relay(relay_url));
            }
            for ip in overlay_filter.filter_socket_addrs(addr_resp.direct_addrs) {
                transport_addrs.push(TransportAddr::Ip(ip));
            }
            let addr = EndpointAddr::from_parts(endpoint_id, transport_addrs);
            let info = EndpointInfo::from(addr);
            Ok(Item::new(info, HUB_PROVENANCE, None))
        };
        let stream = n0_future::stream::once_future(fut);
        Some(Box::pin(stream))
    }
}
