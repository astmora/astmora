use std::{net::SocketAddr, path::PathBuf, sync::Arc};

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
            http_bind: "127.0.0.1:8787".parse().unwrap(),
            relay_bind: "127.0.0.1:3340".parse().unwrap(),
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
        let sqlite = match config.db_path.as_deref() {
            Some(path) => SqliteHubStore::open(path)?,
            None => SqliteHubStore::open_in_memory()?,
        };
        let store: Arc<dyn HubStore> = Arc::new(sqlite);
        let blobs = build_blob_store(blob_config).await?;

        let relay =
            EmbeddedRelay::start(config.relay_bind, config.public_relay_url, store.clone())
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
            relay_url: relay.public_url().to_string(),
            public_hub_url: http_url.as_str().trim_end_matches('/').to_owned(),
            allow_register: config.allow_register,
            allow_anonymous_enroll: config.allow_anonymous_enroll,
            access_key: config.access_key.and_then(|k| {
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

    pub async fn shutdown(mut self) {
        if let Some(tx) = self.shutdown_tx.take() {
            let _ = tx.send(());
        }
        let _ = self.http_task.await;
        self.relay.shutdown().await;
    }
}
