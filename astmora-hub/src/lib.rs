//! `astmora-hub`: Central control-plane directory, self-hosted `iroh-relay`,
//! billing & entitlement authority, and native embedded AI model gateway.

pub mod api;
pub mod auth;
pub mod blob_store;
pub mod config;
pub mod events;
pub mod gateway;
pub mod http;
pub mod mailer;
pub mod oauth;
pub mod relay;
pub mod server;
pub mod store;

pub use blob_store::{BlobBackendConfig, BlobError, BlobStore, DEFAULT_MAX_FILE_BYTES};
pub use config::{HubConfig, HubRuntimeOptions};
pub use server::{HubServer, ServerError};
