//! `astmora-hub`: Central control-plane directory + self-hosted `iroh-relay` server.

pub mod admin_http;
pub mod auth;
pub mod billing_http;
pub mod blob_store;
pub mod domain_routes_http;
pub mod events;
pub mod gateway_http;
pub mod groups_http;
pub mod http;
pub mod mailer;
pub mod mesh_groups_http;
pub mod oauth;
pub mod relay;
pub mod server;
pub mod store;

pub use blob_store::{BlobBackendConfig, BlobError, BlobStore, DEFAULT_MAX_FILE_BYTES};
pub use server::{HubConfig, HubServer, ServerError};
