//! `astmora-mesh`: TUN-less user-space P2P networking SDK for Astmora.
//!
//! Compile with `--no-default-features` for lightweight Ed25519 identity + Hub protocol DTOs only,
//! or default `endpoint` feature for the full `iroh`-backed `MeshNode`, loopback workbench tunnel,
//! and resumable SHA-256 file transfer.

pub mod identity;
pub mod proto;

#[cfg(feature = "endpoint")]
pub mod alpn;
#[cfg(feature = "endpoint")]
pub mod discovery;
#[cfg(feature = "endpoint")]
pub mod endpoint;
#[cfg(feature = "endpoint")]
pub mod hub_client;
#[cfg(feature = "endpoint")]
pub mod tunnel;
#[cfg(feature = "endpoint")]
pub mod xfer;

pub use identity::{compute_machine_id, DeviceKeypair, IdentityError};
pub use iroh_base::{EndpointId, RelayUrl, SecretKey};
pub use proto::{
    MeshPairUri, PairInviteMode, ProtoError, SignedRequestHeaders, HEADER_HUB_KEY, SCOPE_COMPUTE,
    SCOPE_GROUP, SCOPE_WORKBENCH, SCOPE_XFER,
};

#[cfg(feature = "endpoint")]
pub use alpn::{MeshAuthorizer, PeerAuthInfo, ALPN_GROUP, ALPN_PING, ALPN_WORKBENCH, ALPN_XFER};
#[cfg(feature = "endpoint")]
pub use endpoint::{MeshError, MeshNode, MeshNodeConfig, PathKind, PingReport, DEFAULT_MAX_XFER_BYTES};
#[cfg(feature = "endpoint")]
pub use hub_client::{HubClient, HubClientError};
#[cfg(feature = "endpoint")]
pub use tunnel::{tcp_upstream_handler, LoopbackTunnel, QuicBiIo, WorkbenchStreamHandler};
#[cfg(feature = "endpoint")]
pub use iroh::endpoint::{RecvStream, SendStream};
#[cfg(feature = "endpoint")]
pub use url::Url;
#[cfg(feature = "endpoint")]
pub use xfer::{XferComplete, XferError};
