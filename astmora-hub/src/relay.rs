use std::{
    net::SocketAddr,
    num::NonZeroU32,
    path::{Path, PathBuf},
    sync::Arc,
};

use base64::{engine::general_purpose::STANDARD as B64_STD, Engine as _};
use iroh_base::RelayUrl;
use iroh_relay::server::{
    Access, AccessControl, ClientRateLimit, ClientRequest, QuicConfig, RelayConfig, RelayUrls,
    Server, ServerConfig, SpawnError,
};
use rustls_pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use thiserror::Error;
use tracing::warn;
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
    #[error("failed to initialize QAD TLS certificate: {0}")]
    QadTls(String),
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
    quic_addr: Option<SocketAddr>,
    quic_cert_der_b64: Option<String>,
}

fn collect_qad_sans(public_url: &RelayUrl, quic_bind_addr: SocketAddr) -> Vec<String> {
    let mut sans = vec![
        "localhost".to_owned(),
        "127.0.0.1".to_owned(),
        "::1".to_owned(),
    ];
    if let Some(host) = public_url.host() {
        let h = match host {
            url::Host::Domain(d) => d.to_owned(),
            url::Host::Ipv4(v4) => v4.to_string(),
            url::Host::Ipv6(v6) => v6.to_string(),
        };
        if !h.is_empty() && !sans.iter().any(|existing| existing == &h) {
            sans.push(h);
        }
    }
    if !quic_bind_addr.ip().is_unspecified() {
        let ip_s = quic_bind_addr.ip().to_string();
        if !sans.iter().any(|existing| existing == &ip_s) {
            sans.push(ip_s);
        }
    }
    sans.sort();
    sans
}

fn build_rustls_server_config(
    cert_der: Vec<u8>,
    key_pkcs8_der: Vec<u8>,
) -> Result<rustls::ServerConfig, RelayError> {
    let certs = vec![CertificateDer::from(cert_der)];
    let key = PrivateKeyDer::from(PrivatePkcs8KeyDer::from(key_pkcs8_der));
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    rustls::ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|e| RelayError::QadTls(format!("protocol versions: {e}")))?
        .with_no_client_auth()
        .with_single_cert(certs, key)
        .map_err(|e| RelayError::QadTls(format!("single cert: {e}")))
}

fn load_or_generate_qad_tls(
    public_url: &RelayUrl,
    quic_bind_addr: SocketAddr,
    cert_dir: Option<&Path>,
) -> Result<(String, rustls::ServerConfig), RelayError> {
    let sans = collect_qad_sans(public_url, quic_bind_addr);
    let sans_marker = sans.join(",");

    if let Some(dir) = cert_dir {
        let cert_path: PathBuf = dir.join("qad-tls-cert.der");
        let key_path: PathBuf = dir.join("qad-tls-key.der");
        let sans_path: PathBuf = dir.join("qad-tls-sans.txt");
        if let (Ok(saved_sans), Ok(cert_der), Ok(key_der)) = (
            std::fs::read_to_string(&sans_path),
            std::fs::read(&cert_path),
            std::fs::read(&key_path),
        ) {
            if saved_sans.trim() == sans_marker {
                match build_rustls_server_config(cert_der.clone(), key_der) {
                    Ok(cfg) => return Ok((B64_STD.encode(&cert_der), cfg)),
                    Err(err) => {
                        warn!(%err, "saved QAD TLS cert invalid, regenerating");
                    }
                }
            }
        }
    }

    let generated = rcgen::generate_simple_self_signed(sans)
        .map_err(|e| RelayError::QadTls(format!("rcgen failed: {e}")))?;
    let cert_der = generated.cert.der().to_vec();
    let key_der = generated.signing_key.serialize_der();
    let cfg = build_rustls_server_config(cert_der.clone(), key_der.clone())?;

    if let Some(dir) = cert_dir {
        if let Err(err) = std::fs::create_dir_all(dir) {
            warn!(%err, dir = %dir.display(), "failed to create QAD cert directory");
        } else {
            let cert_path = dir.join("qad-tls-cert.der");
            let key_path = dir.join("qad-tls-key.der");
            let sans_path = dir.join("qad-tls-sans.txt");
            let _ = std::fs::write(&cert_path, &cert_der);
            if let Err(err) = write_secret_file(&key_path, &key_der) {
                warn!(%err, path = %key_path.display(), "failed to write QAD TLS private key");
            }
            let _ = std::fs::write(&sans_path, &sans_marker);
        }
    }

    Ok((B64_STD.encode(&cert_der), cfg))
}

fn write_secret_file(path: &Path, data: &[u8]) -> std::io::Result<()> {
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

impl EmbeddedRelay {
    pub async fn start(
        bind_addr: SocketAddr,
        public_relay_url: Option<Url>,
        quic_bind_addr: Option<SocketAddr>,
        cert_dir: Option<&Path>,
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
        let mut client_rx = ClientRateLimit::new(
            NonZeroU32::new(50 * 1024 * 1024).expect("non-zero relay rate limit"),
        );
        client_rx.max_burst_bytes = NonZeroU32::new(10 * 1024 * 1024);
        relay_cfg.limits.client_rx = Some(client_rx);
        relay_cfg.relay_urls = Some(
            RelayUrls::new([public_url.clone()]).map_err(|e| RelayError::InvalidUrl {
                url: advertise_url_raw,
                message: format!("{e}"),
            })?,
        );

        let mut server_cfg = ServerConfig::default();
        server_cfg.relay = Some(relay_cfg);

        let quic_cert_der_b64 = if let Some(qbind) = quic_bind_addr {
            let (cert_b64, tls_server_cfg) =
                load_or_generate_qad_tls(&public_url, qbind, cert_dir)?;
            let mut qcfg = QuicConfig::new(qbind);
            qcfg.server_config = Some(tls_server_cfg);
            server_cfg.quic = Some(qcfg);
            Some(cert_b64)
        } else {
            None
        };

        let server = Server::spawn(server_cfg).await?;
        let actual_addr = server.http_addr().unwrap_or(bound_addr);
        let actual_quic_addr = server.quic_addr();

        Ok(Self {
            server,
            bound_addr: actual_addr,
            public_url,
            quic_addr: actual_quic_addr,
            quic_cert_der_b64: actual_quic_addr.and(quic_cert_der_b64),
        })
    }

    pub fn bound_addr(&self) -> SocketAddr {
        self.bound_addr
    }

    pub fn public_url(&self) -> &RelayUrl {
        &self.public_url
    }

    pub fn quic_addr(&self) -> Option<SocketAddr> {
        self.quic_addr
    }

    pub fn quic_cert_der_b64(&self) -> Option<&str> {
        self.quic_cert_der_b64.as_deref()
    }

    pub async fn shutdown(self) {
        let _ = self.server.shutdown().await;
    }
}
