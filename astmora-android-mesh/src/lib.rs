//! Lightweight embedded Astmora Mesh runtime for non-Root Android (`VpnService` + local `/api/mesh/*`).

pub mod engine;
pub mod http_api;
#[cfg(unix)]
pub mod vpn_stack;

#[cfg(target_os = "android")]
mod jni_bridge;

pub use engine::{AndroidMeshEngine, EmbeddedServerHandle};
