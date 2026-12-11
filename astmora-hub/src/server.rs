use std::{net::SocketAddr, path::PathBuf, sync::Arc};

use base64::{engine::general_purpose::STANDARD as B64_STD, Engine as _};
use iroh_base::SecretKey;
use thiserror::Error;
use tokio::{net::TcpListener, sync::oneshot, task::JoinHandle};
use url::Url;

use crate::{
    auth::NonceReplayCache,
    blob_store::{
        build_blob_store, default_blobs_dir_from_db, BlobBackendConfig, BlobError,
        DEFAULT_MAX_FILE_BYTES,
    },
    events::EventBellHub,
    http::{build_router, AppState},
    mesh_groups_http::InviteRateLimiter,
    relay::{EmbeddedRelay, RelayError},
    store::{sqlite::SqliteHubStore, HubStore, StoreError},
};

#[derive(Debug, Error)]
pub enum ServerError {
    #[error("store error: {0}")]
    Store(#[from] StoreError),
    #[error("blob store error: {0}")]
    Blob(#[from] BlobError),
    #[error("relay error: {0}")]
    Relay(#[from] RelayError),
    #[error("http bind error: {0}")]
    Bind(#[from] std::io::Error),
}

#[derive(Clone, Debug)]
pub struct HubConfig {
    pub http_bind: SocketAddr,
    pub relay_bind: SocketAddr,
    /// Optional explicit UDP bind address for QUIC Address Discovery (QAD).
    /// When `None`, automatically derives `(relay_bind.ip(), relay_bind.port() + 1)`
    /// (or port `0` when `relay_bind.port() == 0`) so QAD is enabled out of the box.
    pub relay_quic_bind: Option<SocketAddr>,
    /// Disable the embedded QAD UDP listener (defaults to `false`, i.e. QAD enabled).
    pub disable_relay_quic: bool,
    pub public_hub_url: Option<Url>,
    pub public_relay_url: Option<Url>,
    pub db_path: Option<PathBuf>,
    pub allow_register: bool,
    pub allow_anonymous_enroll: bool,
    pub access_key: Option<String>,
    pub addr_ttl_secs: i64,
}

impl Default for HubConfig {
    fn default() -> Self {
        Self {
            http_bind: "127.0.0.1:16880".parse().unwrap(),
            relay_bind: "127.0.0.1:16881".parse().unwrap(),
            relay_quic_bind: None,
            disable_relay_quic: false,
            public_hub_url: None,
            public_relay_url: None,
            db_path: Some(PathBuf::from("astmora-hub.db")),
            allow_register: true,
            allow_anonymous_enroll: true,
            access_key: None,
            addr_ttl_secs: 300,
        }
    }
}

pub struct HubServer {
    store: Arc<dyn HubStore>,
    http_addr: SocketAddr,
    http_url: Url,
    relay: EmbeddedRelay,
    shutdown_tx: Option<oneshot::Sender<()>>,
    http_task: JoinHandle<()>,
}

impl HubServer {
    pub async fn start(config: HubConfig) -> Result<Self, ServerError> {
        let blob_dir = match config.db_path.as_deref() {
            Some(p) => default_blobs_dir_from_db(Some(p)),
            None => std::env::temp_dir()
                .join(format!("astmora-hub-blobs-{}", uuid::Uuid::new_v4().simple())),
        };
        Self::start_with_blob(
            config,
            BlobBackendConfig::Local { dir: blob_dir },
            DEFAULT_MAX_FILE_BYTES,
        )
        .await
    }

    pub async fn start_with_blob(
        config: HubConfig,
        blob_config: BlobBackendConfig,
        max_file_bytes: usize,
    ) -> Result<Self, ServerError> {
        Self::start_with_blob_and_admin_key(config, blob_config, max_file_bytes, None).await
    }

    pub async fn start_with_blob_and_admin_key(
        config: HubConfig,
        blob_config: BlobBackendConfig,
        max_file_bytes: usize,
        admin_key: Option<String>,
    ) -> Result<Self, ServerError> {
        let cert_dir = config
            .db_path
            .as_deref()
            .and_then(|p| p.parent())
            .filter(|p| !p.as_os_str().is_empty());
        let signing_key = load_or_create_hub_signing_key(cert_dir)?;

        let sqlite = match config.db_path.as_deref() {
            Some(path) => SqliteHubStore::open(path)?,
            None => SqliteHubStore::open_in_memory()?,
        };
        sqlite.set_hub_signing_key(signing_key.clone());
        let store: Arc<dyn HubStore> = Arc::new(sqlite);
        let blobs = build_blob_store(blob_config).await?;
        let quic_bind_addr = if config.disable_relay_quic {
            None
        } else {
            Some(config.relay_quic_bind.unwrap_or_else(|| {
                let port = if config.relay_bind.port() == 0 {
                    0
                } else {
                    config.relay_bind.port().saturating_add(1)
                };
                SocketAddr::new(config.relay_bind.ip(), port)
            }))
        };

        let relay = EmbeddedRelay::start(
            config.relay_bind,
            config.public_relay_url,
            quic_bind_addr,
            cert_dir,
            store.clone(),
        )
        .await?;

        let listener = TcpListener::bind(config.http_bind).await?;
        let http_addr = listener.local_addr()?;
        let http_url = match config.public_hub_url {
            Some(u) => u,
            None => Url::parse(&format!("http://{http_addr}")).expect("valid http url"),
        };

        let app_state = AppState {
            store: store.clone(),
            blobs,
            max_file_bytes: max_file_bytes.max(1024 * 1024),
            replay_cache: NonceReplayCache::new(),
            bell_hub: EventBellHub::new(),
            signing_key,
            invite_rate_limiter: InviteRateLimiter::new(),
            relay_url: relay.public_url().to_string(),
            relay_quic_port: relay.quic_addr().map(|a| a.port()),
            relay_quic_cert_der_b64: relay.quic_cert_der_b64().map(str::to_owned),
            public_hub_url: http_url.as_str().trim_end_matches('/').to_owned(),
            allow_register: config.allow_register,
            allow_anonymous_enroll: config.allow_anonymous_enroll,
            access_key: config.access_key.and_then(|k| {
                let t = k.trim().to_owned();
                if t.is_empty() { None } else { Some(t) }
            }),
            admin_key: admin_key.and_then(|k| {
                let t = k.trim().to_owned();
                if t.is_empty() { None } else { Some(t) }
            }),
            addr_ttl_secs: config.addr_ttl_secs,
        };
        let router = build_router(app_state);

        let (shutdown_tx, shutdown_rx) = oneshot::channel::<()>();
        let http_task = tokio::spawn(async move {
            let _ = axum::serve(listener, router)
                .with_graceful_shutdown(async move {
                    let _ = shutdown_rx.await;
                })
                .await;
        });

        Ok(Self {
            store,
            http_addr,
            http_url,
            relay,
            shutdown_tx: Some(shutdown_tx),
            http_task,
        })
    }

    pub fn store(&self) -> &Arc<dyn HubStore> {
        &self.store
    }

    pub fn http_addr(&self) -> SocketAddr {
        self.http_addr
    }

    pub fn http_url(&self) -> &Url {
        &self.http_url
    }

    pub fn relay_addr(&self) -> SocketAddr {
        self.relay.bound_addr()
    }

    pub fn relay_url(&self) -> &iroh_base::RelayUrl {
        self.relay.public_url()
    }

    pub fn relay_quic_addr(&self) -> Option<SocketAddr> {
        self.relay.quic_addr()
    }

    pub fn relay_quic_cert_der_b64(&self) -> Option<&str> {
        self.relay.quic_cert_der_b64()
    }

    pub async fn shutdown(mut self) {
        if let Some(tx) = self.shutdown_tx.take() {
            let _ = tx.send(());
        }
        let _ = self.http_task.await;
        self.relay.shutdown().await;
    }
}

fn load_or_create_hub_signing_key(
    cert_dir: Option<&std::path::Path>,
) -> Result<SecretKey, std::io::Error> {
    let Some(dir) = cert_dir else {
        return Ok(SecretKey::generate());
    };
    std::fs::create_dir_all(dir)?;
    let key_path = dir.join("hub-signing.key");
    if key_path.exists() {
        let raw = std::fs::read_to_string(&key_path)?;
        let trimmed = raw.trim();
        if let Ok(bytes) = B64_STD.decode(trimmed) {
            if bytes.len() == 32 {
                let mut arr = [0u8; 32];
                arr.copy_from_slice(&bytes);
                return Ok(SecretKey::from_bytes(&arr));
            }
        }
    }
    let key = SecretKey::generate();
    let encoded = B64_STD.encode(key.to_bytes());
    std::fs::write(&key_path, encoded)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&key_path, std::fs::Permissions::from_mode(0o600));
    }
    Ok(key)
}
