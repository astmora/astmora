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
    mailer::{EmailMailer, MailerConfig},
    mesh_groups_http::InviteRateLimiter,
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
    wal_task: JoinHandle<()>,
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
        let cert_dir = resolve_cert_dir(config.db_path.as_deref());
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

        let public_hub_url = http_url.as_str().trim_end_matches('/').to_owned();
        let mailer = Arc::new(EmailMailer::new(MailerConfig::from_env()));
        let oauth = Arc::new(OAuthService::new(OAuthConfig::from_env(&public_hub_url)));
        let require_email_register = std::env::var("ASTMORA_HUB_REQUIRE_EMAIL_REGISTER")
            .ok()
            .map(|s| matches!(s.trim().to_ascii_lowercase().as_str(), "1" | "true" | "yes" | "on"))
            .unwrap_or(false);

        let edition = std::env::var("ASTMORA_HUB_EDITION")
            .ok()
            .map(|s| astmora_mesh::proto::HubEdition::from_str_lossy(&s))
            .unwrap_or(astmora_mesh::proto::HubEdition::PersonalSaas);
        let billing_mode = std::env::var("ASTMORA_HUB_BILLING_MODE")
            .ok()
            .map(|s| astmora_mesh::proto::BillingMode::from_str_lossy(&s))
            .unwrap_or(astmora_mesh::proto::BillingMode::FreeAll);
        let free_all_effective_plan_id = std::env::var("ASTMORA_HUB_FREE_ALL_PLAN")
            .ok()
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| astmora_mesh::proto::PLAN_MAX.to_owned());
        let self_serve_checkout_enabled = std::env::var("ASTMORA_HUB_SELF_SERVE_CHECKOUT")
            .ok()
            .map(|s| matches!(s.trim().to_ascii_lowercase().as_str(), "1" | "true" | "yes" | "on"))
            .unwrap_or(false);
        let billing_notice = std::env::var("ASTMORA_HUB_BILLING_NOTICE")
            .ok()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty());
        let default_billing = astmora_mesh::proto::BillingPublicInfo {
            edition,
            billing_mode,
            subscriptions_enabled: billing_mode == astmora_mesh::proto::BillingMode::Subscription,
            default_plan_id: astmora_mesh::proto::PLAN_FREE.to_owned(),
            free_all_effective_plan_id,
            self_serve_checkout_enabled,
            notice: billing_notice,
        };

        let admin_creds = match store.get_admin_credentials().await? {
            Some(existing) => existing,
            None => {
                let default_user = std::env::var("ASTMORA_HUB_ADMIN_USER")
                    .ok()
                    .map(|s| s.trim().to_owned())
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| "admin".to_owned());
                let default_pass = std::env::var("ASTMORA_HUB_ADMIN_PASSWORD")
                    .ok()
                    .map(|s| s.trim().to_owned())
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| "admin123".to_owned());
                let is_default_password = default_pass == "admin123";
                let password_hash = crate::auth::hash_password(&default_pass).map_err(|e| {
                    StoreError::Storage(format!("hash default admin password: {e}"))
                })?;
                let initial = crate::store::AdminCredentialsRecord {
                    username: default_user,
                    password_hash,
                    is_default_password,
                    token_epoch: 1,
                    updated_at: chrono::Utc::now().to_rfc3339(),
                };
                store.save_admin_credentials(&initial).await?;
                initial
            }
        };

        let default_gateway = crate::gateway_http::default_gateway_config_from_env();
        let gateway_http = reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(12))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());

        let app_state = AppState {
            store: store.clone(),
            blobs,
            max_file_bytes: max_file_bytes.max(1024 * 1024),
            replay_cache: NonceReplayCache::new(),
            bell_hub: EventBellHub::new(),
            signing_key,
            invite_rate_limiter: InviteRateLimiter::new(),
            mailer,
            oauth,
            require_email_register,
            default_billing,
            default_gateway,
            gateway_http,
            relay_url: relay.public_url().to_string(),
            relay_quic_port: relay.quic_addr().map(|a| a.port()),
            relay_quic_cert_der_b64: relay.quic_cert_der_b64().map(str::to_owned),
            public_hub_url,
            public_domain_base: std::env::var("ASTMORA_HUB_PUBLIC_DOMAIN")
                .ok()
                .map(|s| s.trim().trim_matches('.').to_ascii_lowercase())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| astmora_mesh::proto::DEFAULT_PUBLIC_DOMAIN_BASE.to_owned()),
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
            // Skip immediate first tick at startup.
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
            shutdown_tx: Some(shutdown_tx),
            http_task,
            wal_task,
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
        if let Some(tx) = self.shutdown_tx.take() {
            let _ = tx.send(());
        }
        let _ = self.http_task.await;
        self.relay.shutdown().await;
        if let Err(err) = self.store.wal_checkpoint_passive().await {
            tracing::warn!(%err, "final hub SQLite WAL checkpoint on shutdown failed");
        }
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
