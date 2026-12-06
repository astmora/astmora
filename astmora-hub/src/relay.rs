use std::{net::SocketAddr, sync::Arc};

use iroh_base::RelayUrl;
use iroh_relay::server::{
    Access, AccessControl, ClientRequest, RelayConfig, RelayUrls, Server, ServerConfig, SpawnError,
};
use thiserror::Error;
use url::Url;

use crate::store::HubStore;

#[derive(Debug, Error)]
pub enum RelayError {
    #[error("failed to bind relay listener at {addr}: {source}")]
    Bind {
        addr: SocketAddr,
        #[source]
        source: std::io::Error,
    },
    #[error("invalid relay url '{url}': {message}")]
    InvalidUrl { url: String, message: String },
    #[error("failed to spawn embedded iroh-relay server: {0}")]
    Spawn(#[from] SpawnError),
}

/// AccessControl hook for `iroh-relay`: permits only registered, unrevoked `devices.node_id` entries.
#[derive(Clone)]
pub struct HubRelayAccessControl {
    store: Arc<dyn HubStore>,
}

impl std::fmt::Debug for HubRelayAccessControl {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HubRelayAccessControl").finish()
    }
}

impl HubRelayAccessControl {
    pub fn new(store: Arc<dyn HubStore>) -> Self {
        Self { store }
    }
}

impl AccessControl for HubRelayAccessControl {
    async fn on_connect(&self, request: &ClientRequest) -> Access {
        let node_id = request.endpoint_id().to_string();
        match self.store.is_device_active(&node_id).await {
            Ok(true) => Access::Allow,
            Ok(false) => Access::Deny {
                reason: Some("device is not registered or has been revoked".into()),
            },
            Err(err) => Access::Deny {
                reason: Some(format!("relay auth lookup error: {err}")),
            },
        }
    }
}

pub struct EmbeddedRelay {
    server: Server,
    bound_addr: SocketAddr,
    public_url: RelayUrl,
}

impl EmbeddedRelay {
    pub async fn start(
        bind_addr: SocketAddr,
        public_relay_url: Option<Url>,
        store: Arc<dyn HubStore>,
    ) -> Result<Self, RelayError> {
        let std_listener =
            std::net::TcpListener::bind(bind_addr).map_err(|source| RelayError::Bind {
                addr: bind_addr,
                source,
            })?;
        let bound_addr = std_listener
            .local_addr()
            .map_err(|source| RelayError::Bind {
                addr: bind_addr,
                source,
            })?;

        let advertise_url_raw = match public_relay_url {
            Some(u) => u.to_string(),
            None => format!("http://{bound_addr}"),
        };
        let public_url: RelayUrl =
            advertise_url_raw
                .parse()
                .map_err(|e| RelayError::InvalidUrl {
                    url: advertise_url_raw.clone(),
                    message: format!("{e}"),
                })?;

        let mut relay_cfg =
            RelayConfig::from_http_listener(std_listener).map_err(|source| RelayError::Bind {
                addr: bind_addr,
                source,
            })?;
        relay_cfg.access = Arc::new(HubRelayAccessControl::new(store));
        relay_cfg.key_cache_capacity = Some(4096);
        relay_cfg.relay_urls = Some(
            RelayUrls::new([public_url.clone()]).map_err(|e| RelayError::InvalidUrl {
                url: advertise_url_raw,
                message: format!("{e}"),
            })?,
        );

        let mut server_cfg = ServerConfig::default();
        server_cfg.relay = Some(relay_cfg);

        let server = Server::spawn(server_cfg).await?;
        let actual_addr = server.http_addr().unwrap_or(bound_addr);

        Ok(Self {
            server,
            bound_addr: actual_addr,
            public_url,
        })
    }

    pub fn bound_addr(&self) -> SocketAddr {
        self.bound_addr
    }

    pub fn public_url(&self) -> &RelayUrl {
        &self.public_url
    }

    pub async fn shutdown(self) {
        let _ = self.server.shutdown().await;
    }
}
