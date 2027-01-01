use std::{net::SocketAddr, sync::Arc};

use base64::{engine::general_purpose::STANDARD as B64_STD, Engine as _};
use iroh_base::SecretKey;
use thiserror::Error;
use tokio::{net::TcpListener, sync::oneshot, task::JoinHandle};
use url::Url;

use crate::{
    api::{
        gateway::HubBillingLedgerHook,
        mesh_groups::InviteRateLimiter,
        web_remote::{WebRemoteConfig, WebRemoteGateway},
    },
    auth::NonceReplayCache,
    blob_store::{
        build_blob_store, default_blobs_dir_from_db, BlobBackendConfig, BlobError,
        DEFAULT_MAX_FILE_BYTES,
    },
    config::{HubConfig, HubRuntimeOptions},
    events::EventBellHub,
    gateway,
    http::{build_router, AppState},
    mailer::{EmailMailer, MailerConfig},
    oauth::{OAuthConfig, OAuthService},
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
    #[error("gateway init error: {0}")]
    Gateway(String),
}

pub struct HubServer {
    store: Arc<dyn HubStore>,
    http_addr: SocketAddr,
    http_url: Url,
    relay: EmbeddedRelay,
    web_remote: WebRemoteGateway,
    shutdown_tx: Option<oneshot::Sender<()>>,
    http_task: JoinHandle<()>,
    wal_task: JoinHandle<()>,
    gateway_tasks: (JoinHandle<()>, JoinHandle<()>),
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
        let mut options = HubRuntimeOptions::from_env();
        options.max_file_bytes = max_file_bytes;
        if admin_key.is_some() {
            options.admin_key = admin_key;
        }
        Self::start_with_options(config, blob_config, options).await
    }

    pub async fn start_with_options(
        config: HubConfig,
        blob_config: BlobBackendConfig,
        options: HubRuntimeOptions,
    ) -> Result<Self, ServerError> {
        let cert_dir = resolve_cert_dir(config.db_path.as_deref());
        let signing_key = load_or_create_named_secret_key(cert_dir, "hub-signing.key")?;
        let web_gateway_key = load_or_create_named_secret_key(cert_dir, "web-gateway.key")?;

        let sqlite = match config.db_path.as_deref() {
            Some(path) => SqliteHubStore::open(path)?,
            None => SqliteHubStore::open_in_memory()?,
        };
        sqlite.set_hub_signing_key(signing_key.clone());
        let shared_db_conn = sqlite.shared_conn();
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

        let public_hub_url = http_url.as_str().trim_end_matches('/').to_owned();
        let mailer = Arc::new(EmailMailer::new(MailerConfig::from_env()));
        let oauth = Arc::new(OAuthService::new(OAuthConfig::from_env(&public_hub_url)));

        let admin_creds = match store.get_admin_credentials().await? {
            Some(existing) => existing,
            None => {
                let is_default_password = options.default_admin_password == "admin123";
                let password_hash =
                    crate::auth::hash_password(&options.default_admin_password).map_err(|e| {
                        StoreError::Storage(format!("hash default admin password: {e}"))
                    })?;
                let initial = crate::store::AdminCredentialsRecord {
                    username: options.default_admin_user.clone(),
                    password_hash,
                    is_default_password,
                    token_epoch: 1,
                    updated_at: chrono::Utc::now().to_rfc3339(),
                };
                store.save_admin_credentials(&initial).await?;
                initial
            }
        };
        if admin_creds.is_default_password {
            tracing::warn!(
                username = %admin_creds.username,
                "Hub Admin Console is using the initial default password; please change it immediately after login or set ASTMORA_HUB_ADMIN_PASSWORD"
            );
        }
        if public_hub_url.starts_with("http://") {
            if let Ok(parsed) = Url::parse(&public_hub_url) {
                let is_raw_public_ip = matches!(
                    parsed.host(),
                    Some(url::Host::Ipv4(v4)) if !v4.is_loopback() && !v4.is_private()
                );
                if is_raw_public_ip {
                    tracing::warn!(
                        public_hub_url = %public_hub_url,
                        "ASTMORA_HUB_PUBLIC_URL points to a plaintext public IP; set it to your HTTPS domain (e.g. https://hub.astmora.ai) so Web Remote Control uses Secure Context & WebCodecs"
                    );
                }
            }
        }

        let gateway_http = reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(12))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        let bell_hub = EventBellHub::new();

        // Initialize the native AI gateway sharing Hub's single SQLite database (`astmora-hub.db`).
        let key_seal_secret = format!(
            "hub-gateway-{}",
            crate::auth::sha256_hex(&B64_STD.encode(signing_key.to_bytes()))
        );
        let gateway_store = Arc::new(
            gateway::store::Store::from_shared_conn(shared_db_conn)
                .map_err(|e| ServerError::Gateway(format!("init unified gateway schema: {e}")))?,
        );
        let engine_cfg = match gateway_store
            .load_engine_config()
            .map_err(|e| ServerError::Gateway(format!("load gateway config from sqlite: {e}")))?
        {
            Some(existing) => existing,
            None => {
                // Optional one-time auto-import from a legacy standalone `astmora-router` config.yaml.
                let mut loaded = gateway::config::GatewayEngineConfig::default();
                if let Some(ref yaml_path) = options.legacy_router_config_path {
                    if yaml_path.is_file() {
                        loaded = gateway::config::GatewayEngineConfig::load_legacy_yaml_file(
                            yaml_path,
                        )
                        .map_err(|e| {
                            ServerError::Gateway(format!(
                                "import legacy router yaml {}: {e}",
                                yaml_path.display()
                            ))
                        })?;
                        gateway_store.save_engine_config(&loaded).map_err(|e| {
                            ServerError::Gateway(format!(
                                "persist imported gateway config: {e}"
                            ))
                        })?;
                        tracing::info!(
                            path = %yaml_path.display(),
                            upstreams = loaded.upstreams.len(),
                            "imported legacy astmora-router config.yaml into astmora-hub.db"
                        );
                    }
                }
                loaded
            }
        };
        let billing_hook = Arc::new(HubBillingLedgerHook::new(
            store.clone(),
            bell_hub.clone(),
            options.default_billing.clone(),
            signing_key.public(),
        ));
        let gateway_state = gateway::build_gateway_state(
            engine_cfg,
            key_seal_secret,
            gateway_store,
            Some(billing_hook),
        )
        .map_err(|e| ServerError::Gateway(format!("build gateway state: {e}")))?;
        let gateway_tasks = gateway::spawn_background_tasks(gateway_state.clone());

        let web_remote = WebRemoteGateway::new(
            WebRemoteConfig::from_env(),
            web_gateway_key,
            relay.public_url().to_string(),
        );
        let store_packages_dir = match std::env::var("ASTMORA_HUB_STORE_PACKAGES_DIR")
            .ok()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
        {
            Some(dir) => std::path::PathBuf::from(dir),
            None => match config.db_path.as_deref() {
                Some(p) => p
                    .parent()
                    .filter(|d| !d.as_os_str().is_empty())
                    .unwrap_or_else(|| std::path::Path::new("."))
                    .join("store-packages"),
                None => std::env::temp_dir().join(format!(
                    "astmora-hub-store-packages-{}",
                    uuid::Uuid::new_v4().simple()
                )),
            },
        };
        let _ = std::fs::create_dir_all(&store_packages_dir);
        let app_state = AppState {
            store: store.clone(),
            blobs,
            store_packages_dir,
            max_file_bytes: options.max_file_bytes.max(1024 * 1024),
            replay_cache: NonceReplayCache::new(),
            bell_hub,
            signing_key,
            invite_rate_limiter: InviteRateLimiter::new(),
            mailer,
            oauth,
            require_email_register: options.require_email_register,
            default_billing: options.default_billing,
            default_hubnet: options.default_hubnet,
            default_gateway: options.default_gateway,
            gateway_http,
            gateway: gateway_state,
            web_remote: web_remote.clone(),
            relay_url: relay.public_url().to_string(),
            relay_quic_port: relay.quic_addr().map(|a| a.port()),
            relay_quic_cert_der_b64: relay.quic_cert_der_b64().map(str::to_owned),
            public_hub_url,
            public_domain_base: options.public_domain_base,
            allow_register: config.allow_register,
            allow_anonymous_enroll: config.allow_anonymous_enroll,
            access_key: config.access_key.and_then(|k| {
                let t = k.trim().to_owned();
                if t.is_empty() {
                    None
                } else {
                    Some(t)
                }
            }),
            admin_key: options.admin_key.and_then(|k| {
                let t = k.trim().to_owned();
                if t.is_empty() {
                    None
                } else {
                    Some(t)
                }
            }),
            admin_auth: Arc::new(std::sync::RwLock::new(admin_creds)),
            addr_ttl_secs: config.addr_ttl_secs,
        };
        let router = build_router(app_state);

        let (shutdown_tx, shutdown_rx) = oneshot::channel::<()>();
        let http_task = tokio::spawn(async move {
            let _ = axum::serve(
                listener,
                router.into_make_service_with_connect_info::<SocketAddr>(),
            )
            .with_graceful_shutdown(async move {
                let _ = shutdown_rx.await;
            })
            .await;
        });

        let wal_store = store.clone();
        let wal_task = tokio::spawn(async move {
            let mut interval = tokio::time::interval(std::time::Duration::from_secs(300));
            interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            interval.tick().await;
            loop {
                interval.tick().await;
                if let Err(err) = wal_store.wal_checkpoint_passive().await {
                    tracing::warn!(%err, "periodic hub SQLite WAL checkpoint failed");
                }
            }
        });

        Ok(Self {
            store,
            http_addr,
            http_url,
            relay,
            web_remote,
            shutdown_tx: Some(shutdown_tx),
            http_task,
            wal_task,
            gateway_tasks,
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
        self.wal_task.abort();
        self.gateway_tasks.0.abort();
        self.gateway_tasks.1.abort();
        if let Some(tx) = self.shutdown_tx.take() {
            let _ = tx.send(());
        }
        let _ = self.http_task.await;
        self.web_remote.shutdown().await;
        self.relay.shutdown().await;
        if let Err(err) = self.store.wal_checkpoint_passive().await {
            tracing::warn!(%err, "final hub SQLite WAL checkpoint on shutdown failed");
        }
    }
}

#[cfg_attr(not(test), allow(dead_code))]
fn load_or_create_hub_signing_key(
    cert_dir: Option<&std::path::Path>,
) -> Result<SecretKey, std::io::Error> {
    load_or_create_named_secret_key(cert_dir, "hub-signing.key")
}

fn load_or_create_named_secret_key(
    cert_dir: Option<&std::path::Path>,
    filename: &str,
) -> Result<SecretKey, std::io::Error> {
    let Some(dir) = cert_dir else {
        return Ok(SecretKey::generate());
    };
    std::fs::create_dir_all(dir)?;
    let key_path = dir.join(filename);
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
    write_secret_file(&key_path, encoded.as_bytes())?;
    Ok(key)
}

fn write_secret_file(path: &std::path::Path, data: &[u8]) -> Result<(), std::io::Error> {
    use std::io::Write as _;
    #[cfg(unix)]
    {
        use std::os::unix::fs::{OpenOptionsExt as _, PermissionsExt as _};
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(path)?;
        let _ = file.set_permissions(std::fs::Permissions::from_mode(0o600));
        file.write_all(data)?;
        file.sync_all()?;
        Ok(())
    }
    #[cfg(not(unix))]
    {
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .open(path)?;
        file.write_all(data)?;
        file.sync_all()?;
        Ok(())
    }
}

fn resolve_cert_dir(db_path: Option<&std::path::Path>) -> Option<&std::path::Path> {
    db_path.map(|p| match p.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent,
        _ => std::path::Path::new("."),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn resolve_cert_dir_handles_bare_filename_and_in_memory() {
        assert_eq!(resolve_cert_dir(None), None);
        assert_eq!(
            resolve_cert_dir(Some(Path::new("astmora-hub.db"))),
            Some(Path::new("."))
        );
        assert_eq!(
            resolve_cert_dir(Some(Path::new("/var/lib/astmora/hub.db"))),
            Some(Path::new("/var/lib/astmora"))
        );
    }

    #[test]
    fn signing_key_persists_with_0600_mode() {
        let dir = tempfile::tempdir().expect("tempdir");
        let k1 = load_or_create_hub_signing_key(Some(dir.path())).expect("create key");
        let k2 = load_or_create_hub_signing_key(Some(dir.path())).expect("reload key");
        assert_eq!(k1.public(), k2.public());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = std::fs::metadata(dir.path().join("hub-signing.key"))
                .expect("metadata")
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(mode, 0o600);
        }
    }
}
