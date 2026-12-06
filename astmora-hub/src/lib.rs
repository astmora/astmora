//! `astmora-hub`: Central control-plane directory + self-hosted `iroh-relay` server.

pub mod auth;
pub mod blob_store;
pub mod events;
pub mod groups_http;
pub mod http;
pub mod relay;
pub mod server;
pub mod store;

pub use blob_store::{BlobBackendConfig, BlobError, BlobStore, DEFAULT_MAX_FILE_BYTES};
pub use server::{HubConfig, HubServer, ServerError};
