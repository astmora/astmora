//! Wildcard Public Domain HTTPS/WebSocket Edge Ingress (`*.astmora.ai`) over Mesh QUIC.
//!
//! Runs directly inside `astmora-node` / `astmora-node-relay` on public edge nodes
//! (e.g. `server-184`, `relay-54`, `relay-130`):
//! - Terminates TLS on `--ingress-https-bind` (default `0.0.0.0:443`) using a hot-reloading
//!   wildcard certificate (`--ingress-cert` / `--ingress-key`), so ACME renewals (`lego --dns spaceship`)
//!   apply with zero downtime.
//! - Optionally listens on `--ingress-http-bind` (e.g. `0.0.0.0:80`) to issue safe `301` redirects
//!   to `https://<host><path>` for hosts matching `.{domain_base}`.
//! - Extracts the single-label `<slug>` from `Host: <slug>.<domain_base>`, looks up the enabled
//!   route via `HubClient::resolve_domain_route` (with a short bounded TTL cache), and streams
//!   HTTP/1.1 + WebSocket traffic directly to the target node over `/astmora/fwd/1`:
//!   - `DomainRouteTargetKind::WebUi` -> `ForwardPurpose::Ingress` (only succeeds if the target
//!     node runs `ServerWebAccess` with token protection enabled; never dials management port `8000`).
//!   - `DomainRouteTargetKind::HttpPort` -> `ForwardPurpose::Jump` (subject to target node's
//!     SSRF & protected-port guards, with optional upstream TLS for local self-signed HTTPS apps).

use std::{
    collections::HashMap,
    convert::Infallible,
    net::{IpAddr, SocketAddr},
    path::{Path, PathBuf},
    sync::{Arc, RwLock},
    time::{Duration, Instant, SystemTime},
};

use astmora_mesh::{
    await_forward_response, open_forward_stream_pipelined_with_conn,
    proto::{validate_domain_slug, DomainRouteTargetKind, DomainRouteView},
    EndpointId, ForwardPurpose, MeshNode, QuicBiIo,
};
use bytes::Bytes;
use http_body_util::{combinators::BoxBody, BodyExt, Full};
use hyper::{
    body::Incoming,
    header::{self, HeaderName, HeaderValue},
    server::conn::http1 as server_http1,
    service::service_fn,
    Request, Response, StatusCode, Uri, Version,
};
use hyper_util::{
    rt::{TokioExecutor, TokioIo},
    server::conn::auto as server_auto,
};
use rustls::{
    client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier},
    crypto::ring::sign::any_supported_type,
    pki_types::{pem::PemObject, CertificateDer, PrivateKeyDer, ServerName, UnixTime},
    server::{ClientHello, ResolvesServerCert},
    sign::CertifiedKey,
    ClientConfig, DigitallySignedStruct, Error as RustlsError, ServerConfig, SignatureScheme,
};
use tokio::{
    io::{AsyncRead, AsyncWrite},
    net::TcpListener,
    sync::{watch, Semaphore},
    task::JoinHandle,
};
use tokio_rustls::{TlsAcceptor, TlsConnector};
use tracing::{debug, info, warn};

const MAX_CONCURRENT_INGRESS_CLIENTS: usize = 256;
const TLS_HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);
const UPSTREAM_DIAL_TIMEOUT: Duration = Duration::from_secs(12);
const ROUTE_CACHE_HIT_TTL: Duration = Duration::from_secs(5);
const ROUTE_CACHE_MISS_TTL: Duration = Duration::from_secs(2);
const ROUTE_CACHE_MAX_ENTRIES: usize = 4096;
const CERT_RELOAD_INTERVAL: Duration = Duration::from_secs(30);

#[derive(Clone, Debug)]
pub struct NodeIngressConfig {
    /// Wildcard base domain (e.g. `"astmora.ai"` -> matches `<slug>.astmora.ai`).
    pub domain_base: String,
    /// Public HTTPS bind address (e.g. `0.0.0.0:443`).
    pub https_bind: SocketAddr,
    /// Optional HTTP bind address (e.g. `0.0.0.0:80`) that redirects `.<domain_base>` to HTTPS.
    pub http_bind: Option<SocketAddr>,
    /// Path to PEM certificate chain (`fullchain.pem`).
    pub cert_path: PathBuf,
    /// Path to PEM private key (`privkey.pem`).
    pub key_path: PathBuf,
    /// Optional static website dist directory served for apex (`<domain_base>`) and `www.<domain_base>`.
    pub site_dir: Option<PathBuf>,
    /// Optional local webroot directory for HTTP-01 `/.well-known/acme-challenge/*` on port 80.
    pub acme_webroot: Option<PathBuf>,
    /// Optional peer `host:port` (e.g. `144.225.124.184:80`) to proxy HTTP-01 ACME challenges to
    /// when this edge node shares multi-A-record DNS with the primary cert-issuing node.
    pub acme_proxy_upstream: Option<String>,
}

pub struct RunningNodeIngress {
    domain_base: String,
    https_addr: SocketAddr,
    http_addr: Option<SocketAddr>,
    stop_tx: watch::Sender<bool>,
    tasks: Vec<JoinHandle<()>>,
}

impl RunningNodeIngress {
    pub fn domain_base(&self) -> &str {
        &self.domain_base
    }

    pub fn https_addr(&self) -> SocketAddr {
        self.https_addr
    }

    pub fn http_addr(&self) -> Option<SocketAddr> {
        self.http_addr
    }

    pub async fn shutdown(mut self) {
        let _ = self.stop_tx.send(true);
        for task in self.tasks.drain(..) {
            task.abort();
            let _ = task.await;
        }
    }
}

impl Drop for RunningNodeIngress {
    fn drop(&mut self) {
        let _ = self.stop_tx.send(true);
        for task in self.tasks.drain(..) {
            task.abort();
        }
    }
}

#[derive(Debug)]
struct ReloadingCertResolver {
    current: RwLock<Arc<CertifiedKey>>,
}

impl ReloadingCertResolver {
    fn load(cert_path: &Path, key_path: &Path) -> Result<Arc<CertifiedKey>, String> {
        let cert_pem = std::fs::read(cert_path)
            .map_err(|e| format!("读取 Ingress 证书文件 {} 失败：{e}", cert_path.display()))?;
        let key_pem = std::fs::read(key_path)
            .map_err(|e| format!("读取 Ingress 私钥文件 {} 失败：{e}", key_path.display()))?;
        let certs: Vec<CertificateDer<'static>> = CertificateDer::pem_slice_iter(&cert_pem)
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| format!("解析 PEM 证书链失败：{e}"))?;
        if certs.is_empty() {
            return Err(format!("证书文件 {} 中未找到有效证书", cert_path.display()));
        }
        let key = PrivateKeyDer::from_pem_slice(&key_pem)
            .map_err(|e| format!("解析 PEM 私钥失败：{e}"))?;
        let signing_key = any_supported_type(&key)
            .map_err(|e| format!("初始化证书签名密钥失败：{e}"))?;
        Ok(Arc::new(CertifiedKey::new(certs, signing_key)))
    }

    fn new(cert_path: &Path, key_path: &Path) -> Result<Self, String> {
        let initial = Self::load(cert_path, key_path)?;
        Ok(Self {
            current: RwLock::new(initial),
        })
    }

    fn swap(&self, next: Arc<CertifiedKey>) {
        if let Ok(mut guard) = self.current.write() {
            *guard = next;
        }
    }
}

impl ResolvesServerCert for ReloadingCertResolver {
    fn resolve(&self, _client_hello: ClientHello<'_>) -> Option<Arc<CertifiedKey>> {
        self.current.read().ok().map(|g| Arc::clone(&g))
    }
}

fn file_stamp(path: &Path) -> Option<(SystemTime, u64)> {
    let meta = std::fs::metadata(path).ok()?;
    Some((meta.modified().ok()?, meta.len()))
}

struct RouteCacheEntry {
    route: Option<DomainRouteView>,
    expires_at: Instant,
}

#[derive(Default)]
struct RouteCache {
    entries: HashMap<String, RouteCacheEntry>,
}

impl RouteCache {
    fn get(&self, slug: &str) -> Option<Option<DomainRouteView>> {
        let entry = self.entries.get(slug)?;
        if Instant::now() < entry.expires_at {
            Some(entry.route.clone())
        } else {
            None
        }
    }

    fn put(&mut self, slug: String, route: Option<DomainRouteView>) {
        let now = Instant::now();
        if self.entries.len() >= ROUTE_CACHE_MAX_ENTRIES {
            self.entries.retain(|_, v| v.expires_at > now);
            if self.entries.len() >= ROUTE_CACHE_MAX_ENTRIES {
                self.entries.clear();
            }
        }
        let ttl = if route.is_some() {
            ROUTE_CACHE_HIT_TTL
        } else {
            ROUTE_CACHE_MISS_TTL
        };
        self.entries.insert(
            slug,
            RouteCacheEntry {
                route,
                expires_at: now + ttl,
            },
        );
    }
}

struct IngressState {
    domain_base: String,
    node: Arc<MeshNode>,
    route_cache: RwLock<RouteCache>,
    upstream_tls_connector: TlsConnector,
    site_dir: Option<PathBuf>,
}

impl IngressState {
    async fn resolve_slug(&self, slug: &str) -> Result<Option<DomainRouteView>, String> {
        if let Ok(guard) = self.route_cache.read() {
            if let Some(cached) = guard.get(slug) {
                return Ok(cached);
            }
        }
        let resp = self
            .node
            .hub_client()
            .resolve_domain_route(slug)
            .await
            .map_err(|e| format!("向 Hub 查询域名路由失败：{e}"))?;
        let found = if resp.found { resp.route } else { None };
        if let Ok(mut guard) = self.route_cache.write() {
            guard.put(slug.to_owned(), found.clone());
        }
        Ok(found)
    }
}

/// Verifier used ONLY when an operator explicitly enables `target_tls = true` on a local LAN/NAS
/// route (e.g. self-signed fnOS `:5667` / Proxmox / 1Panel behind Mesh QUIC encryption).
#[derive(Debug)]
struct LocalSelfSignedUpstreamVerifier;

impl ServerCertVerifier for LocalSelfSignedUpstreamVerifier {
    fn verify_server_cert(
        &self,
        _end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, RustlsError> {
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        _message: &[u8],
        _cert: &CertificateDer<'_>,
        _dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, RustlsError> {
        Ok(HandshakeSignatureValid::assertion())
    }

    fn verify_tls13_signature(
        &self,
        _message: &[u8],
        _cert: &CertificateDer<'_>,
        _dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, RustlsError> {
        Ok(HandshakeSignatureValid::assertion())
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        #[allow(deprecated)]
        rustls::crypto::ring::default_provider()
            .signature_verification_algorithms
            .supported_schemes()
    }
}

fn build_upstream_tls_connector() -> TlsConnector {
    #[allow(deprecated)]
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let mut cfg = ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .expect("valid rustls protocol versions")
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(LocalSelfSignedUpstreamVerifier))
        .with_no_client_auth();
    cfg.alpn_protocols = vec![b"http/1.1".to_vec()];
    TlsConnector::from(Arc::new(cfg))
}

/// Returns the normalized host if `raw_host` is the bare apex (`<domain_base>`) or `www.<domain_base>`.
pub fn match_site_host(raw_host: &str, domain_base: &str) -> Option<String> {
    let clean_base = domain_base.trim().trim_matches('.').to_ascii_lowercase();
    if clean_base.is_empty() {
        return None;
    }
    let trimmed = raw_host.trim();
    if trimmed.is_empty() || trimmed.starts_with('[') {
        return None;
    }
    let host_only = trimmed
        .split(':')
        .next()
        .unwrap_or("")
        .trim_end_matches('.')
        .to_ascii_lowercase();
    if host_only == clean_base || host_only == format!("www.{clean_base}") {
        Some(host_only)
    } else {
        None
    }
}

fn extract_acme_challenge_token(path: &str) -> Option<&str> {
    let token = path.strip_prefix("/.well-known/acme-challenge/")?;
    if token.is_empty()
        || token.len() > 128
        || !token
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        return None;
    }
    Some(token)
}

fn static_content_type(path: &Path) -> &'static str {
    match path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .as_deref()
    {
        Some("html" | "htm") => "text/html; charset=utf-8",
        Some("js" | "mjs") => "application/javascript; charset=utf-8",
        Some("css") => "text/css; charset=utf-8",
        Some("svg") => "image/svg+xml",
        Some("png") => "image/png",
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("webp") => "image/webp",
        Some("gif") => "image/gif",
        Some("ico") => "image/x-icon",
        Some("json" | "webmanifest") => "application/json; charset=utf-8",
        Some("xml") => "application/xml; charset=utf-8",
        Some("txt") => "text/plain; charset=utf-8",
        Some("woff2") => "font/woff2",
        Some("woff") => "font/woff",
        Some("wasm") => "application/wasm",
        _ => "application/octet-stream",
    }
}

fn resolve_safe_static_file(site_root: &Path, req_path: &str) -> Option<(PathBuf, bool)> {
    let canon_root = std::fs::canonicalize(site_root).ok()?;
    let trimmed = req_path.trim_start_matches('/');
    let mut rel = PathBuf::new();
    let mut has_extension = false;
    if !trimmed.is_empty() {
        for seg in trimmed.split('/') {
            if seg.is_empty() {
                continue;
            }
            if seg == "."
                || seg == ".."
                || seg.starts_with('.')
                || seg.contains('\\')
                || seg.contains('\0')
            {
                return None;
            }
            rel.push(seg);
        }
        has_extension = rel.extension().is_some();
    }

    let candidate = if rel.as_os_str().is_empty() {
        canon_root.join("index.html")
    } else {
        canon_root.join(&rel)
    };
    if let Ok(canon_file) = std::fs::canonicalize(&candidate) {
        if canon_file.starts_with(&canon_root) && canon_file.is_file() {
            let is_immutable_asset = rel
                .components()
                .next()
                .is_some_and(|c| c.as_os_str() == "assets");
            return Some((canon_file, is_immutable_asset));
        }
    }
    if !has_extension {
        let fallback = canon_root.join("index.html");
        if let Ok(canon_index) = std::fs::canonicalize(&fallback) {
            if canon_index.starts_with(&canon_root) && canon_index.is_file() {
                return Some((canon_index, false));
            }
        }
    }
    None
}

async fn serve_static_site(
    site_root: &Path,
    req: &Request<Incoming>,
) -> Response<BoxBody<Bytes, hyper::Error>> {
    let method = req.method();
    if method != hyper::Method::GET && method != hyper::Method::HEAD {
        return html_error_response(StatusCode::METHOD_NOT_ALLOWED, "仅支持 GET/HEAD 请求。");
    }
    let Some((file_path, is_immutable_asset)) =
        resolve_safe_static_file(site_root, req.uri().path())
    else {
        return html_error_response(StatusCode::NOT_FOUND, "未找到请求的静态资源。");
    };
    let bytes = match tokio::fs::read(&file_path).await {
        Ok(b) => b,
        Err(_) => return html_error_response(StatusCode::NOT_FOUND, "读取静态资源失败。"),
    };
    let content_type = static_content_type(&file_path);
    let cache_control = if is_immutable_asset {
        "public, max-age=31536000, immutable"
    } else if content_type.starts_with("text/html") {
        "no-cache"
    } else {
        "public, max-age=3600"
    };
    let content_len = bytes.len();
    let body = if method == hyper::Method::HEAD {
        full_body(Bytes::new())
    } else {
        full_body(bytes)
    };
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, content_type)
        .header(header::CONTENT_LENGTH, content_len)
        .header(header::CACHE_CONTROL, cache_control)
        .header(
            HeaderName::from_static("x-content-type-options"),
            HeaderValue::from_static("nosniff"),
        )
        .header(
            HeaderName::from_static("referrer-policy"),
            HeaderValue::from_static("strict-origin-when-cross-origin"),
        )
        .body(body)
        .unwrap()
}

async fn handle_acme_challenge(
    token: &str,
    host: &str,
    webroot: Option<&Path>,
    proxy_upstream: Option<&str>,
) -> Response<BoxBody<Bytes, hyper::Error>> {
    if let Some(root) = webroot {
        let challenge_path = root
            .join(".well-known")
            .join("acme-challenge")
            .join(token);
        if let Ok(bytes) = tokio::fs::read(&challenge_path).await {
            return Response::builder()
                .status(StatusCode::OK)
                .header(header::CONTENT_TYPE, "text/plain; charset=utf-8")
                .header(header::CACHE_CONTROL, "no-store")
                .body(full_body(bytes))
                .unwrap();
        }
    }
    if let Some(upstream) = proxy_upstream.map(str::trim).filter(|s| !s.is_empty()) {
        let addr = upstream
            .strip_prefix("http://")
            .unwrap_or(upstream)
            .trim_end_matches('/');
        let addr_with_port = if addr.contains(':') {
            addr.to_owned()
        } else {
            format!("{addr}:80")
        };
        if let Ok(Ok(stream)) = tokio::time::timeout(
            Duration::from_secs(5),
            tokio::net::TcpStream::connect(&addr_with_port),
        )
        .await
        {
            let io = TokioIo::new(stream);
            if let Ok((mut sender, conn)) = hyper::client::conn::http1::handshake(io).await {
                tokio::spawn(async move {
                    let _ = conn.await;
                });
                let path = format!("/.well-known/acme-challenge/{token}");
                if let Ok(proxy_req) = Request::builder()
                    .method(hyper::Method::GET)
                    .uri(&path)
                    .header(header::HOST, if host.is_empty() { addr } else { host })
                    .body(full_body(Bytes::new()))
                {
                    if let Ok(Ok(resp)) = tokio::time::timeout(
                        Duration::from_secs(5),
                        sender.send_request(proxy_req),
                    )
                    .await
                    {
                        let status = resp.status();
                        let body = resp
                            .into_body()
                            .collect()
                            .await
                            .map(|c| c.to_bytes())
                            .unwrap_or_default();
                        return Response::builder()
                            .status(status)
                            .header(header::CONTENT_TYPE, "text/plain; charset=utf-8")
                            .header(header::CACHE_CONTROL, "no-store")
                            .body(full_body(body))
                            .unwrap();
                    }
                }
            }
        }
    }
    Response::builder()
        .status(StatusCode::NOT_FOUND)
        .header(header::CONTENT_TYPE, "text/plain; charset=utf-8")
        .header(header::CACHE_CONTROL, "no-store")
        .body(full_body("acme challenge not found"))
        .unwrap()
}

/// Extracts a valid single-label `<slug>` from an HTTP `Host` header under `domain_base`.
/// Rejects bare apex, multi-level nested subdomains, invalid characters, and empty labels.
pub fn extract_ingress_slug(raw_host: &str, domain_base: &str) -> Option<String> {
    let clean_base = domain_base.trim().trim_matches('.').to_ascii_lowercase();
    if clean_base.is_empty() {
        return None;
    }
    let trimmed = raw_host.trim();
    if trimmed.is_empty() || trimmed.starts_with('[') {
        return None;
    }
    let host_only = trimmed
        .split(':')
        .next()
        .unwrap_or("")
        .trim_end_matches('.')
        .to_ascii_lowercase();
    let suffix = format!(".{clean_base}");
    let label = host_only.strip_suffix(&suffix)?;
    if label.contains('.') {
        return None;
    }
    // Allow reserved slugs here if an admin explicitly created a route for them; Hub enforces policy.
    validate_domain_slug(label, true).ok()
}

pub async fn start_node_ingress(
    node: Arc<MeshNode>,
    cfg: NodeIngressConfig,
) -> Result<RunningNodeIngress, String> {
    let domain_base = cfg.domain_base.trim().trim_matches('.').to_ascii_lowercase();
    if domain_base.is_empty() || !domain_base.contains('.') {
        return Err(format!("无效的泛域名根域：'{}'", cfg.domain_base));
    }

    let resolver = Arc::new(ReloadingCertResolver::new(&cfg.cert_path, &cfg.key_path)?);
    #[allow(deprecated)]
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let mut tls_cfg = ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|e| format!("初始化 Ingress TLS 协议版本失败：{e}"))?
        .with_no_client_auth()
        .with_cert_resolver(Arc::clone(&resolver) as Arc<dyn ResolvesServerCert>);
    tls_cfg.alpn_protocols = vec![b"h2".to_vec(), b"http/1.1".to_vec()];
    let tls_acceptor = TlsAcceptor::from(Arc::new(tls_cfg));

    let https_listener = TcpListener::bind(cfg.https_bind)
        .await
        .map_err(|e| format!("绑定 Ingress HTTPS 地址 {} 失败：{e}", cfg.https_bind))?;
    let https_addr = https_listener
        .local_addr()
        .map_err(|e| format!("读取 Ingress HTTPS 地址失败：{e}"))?;

    let http_listener = match cfg.http_bind {
        Some(addr) => {
            let l = TcpListener::bind(addr)
                .await
                .map_err(|e| format!("绑定 Ingress HTTP 重定向地址 {addr} 失败：{e}"))?;
            let bound = l
                .local_addr()
                .map_err(|e| format!("读取 Ingress HTTP 地址失败：{e}"))?;
            Some((l, bound))
        }
        None => None,
    };
    let http_addr = http_listener.as_ref().map(|(_, a)| *a);

    let site_dir = cfg
        .site_dir
        .clone()
        .filter(|p| !p.as_os_str().is_empty());
    let acme_webroot = cfg
        .acme_webroot
        .clone()
        .filter(|p| !p.as_os_str().is_empty());
    let acme_proxy_upstream = cfg
        .acme_proxy_upstream
        .clone()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty());

    let state = Arc::new(IngressState {
        domain_base: domain_base.clone(),
        node,
        route_cache: RwLock::new(RouteCache::default()),
        upstream_tls_connector: build_upstream_tls_connector(),
        site_dir: site_dir.clone(),
    });

    let (stop_tx, stop_rx) = watch::channel(false);
    let mut tasks = Vec::new();

    // Task 1: Hot-reload certificate & key files every 30s without dropping active connections.
    {
        let resolver_w = Arc::clone(&resolver);
        let cert_path = cfg.cert_path.clone();
        let key_path = cfg.key_path.clone();
        let mut stop_w = stop_rx.clone();
        tasks.push(tokio::spawn(async move {
            let mut last_stamps = (file_stamp(&cert_path), file_stamp(&key_path));
            let mut ticker = tokio::time::interval(CERT_RELOAD_INTERVAL);
            ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            ticker.tick().await;
            loop {
                tokio::select! {
                    changed = stop_w.changed() => {
                        if changed.is_err() || *stop_w.borrow() { break; }
                    }
                    _ = ticker.tick() => {
                        let next_stamps = (file_stamp(&cert_path), file_stamp(&key_path));
                        if next_stamps != last_stamps {
                            match ReloadingCertResolver::load(&cert_path, &key_path) {
                                Ok(new_key) => {
                                    resolver_w.swap(new_key);
                                    last_stamps = next_stamps;
                                    info!(cert = %cert_path.display(), "hot-reloaded wildcard Ingress TLS certificate");
                                }
                                Err(err) => {
                                    warn!(%err, "wildcard Ingress TLS certificate reload skipped; keeping previous cert");
                                }
                            }
                        }
                    }
                }
            }
        }));
    }

    // Task 2: Public HTTPS (:443) accept loop.
    {
        let state_h = Arc::clone(&state);
        let mut stop_h = stop_rx.clone();
        tasks.push(tokio::spawn(async move {
            let client_sem = Arc::new(Semaphore::new(MAX_CONCURRENT_INGRESS_CLIENTS));
            loop {
                let accepted = tokio::select! {
                    changed = stop_h.changed() => {
                        if changed.is_err() || *stop_h.borrow() { break; }
                        continue;
                    }
                    res = https_listener.accept() => res,
                };
                let (tcp, peer_addr) = match accepted {
                    Ok(pair) => pair,
                    Err(err) => {
                        warn!(%err, "Ingress HTTPS accept error");
                        tokio::time::sleep(Duration::from_millis(50)).await;
                        continue;
                    }
                };
                let Ok(permit) = Arc::clone(&client_sem).try_acquire_owned() else {
                    drop(tcp);
                    continue;
                };
                let _ = tcp.set_nodelay(true);
                let acceptor_c = tls_acceptor.clone();
                let state_c = Arc::clone(&state_h);
                tokio::spawn(async move {
                    let _permit = permit;
                    let tls_stream = match tokio::time::timeout(
                        TLS_HANDSHAKE_TIMEOUT,
                        acceptor_c.accept(tcp),
                    )
                    .await
                    {
                        Ok(Ok(s)) => s,
                        Ok(Err(err)) => {
                            debug!(%peer_addr, %err, "Ingress TLS handshake failed");
                            return;
                        }
                        Err(_) => {
                            debug!(%peer_addr, "Ingress TLS handshake timed out");
                            return;
                        }
                    };
                    let io = TokioIo::new(tls_stream);
                    let client_ip = peer_addr.ip();
                    let service = service_fn(move |req: Request<Incoming>| {
                        let st = Arc::clone(&state_c);
                        async move {
                            Ok::<_, Infallible>(handle_ingress_http(st, client_ip, req).await)
                        }
                    });
                    if let Err(err) = server_auto::Builder::new(TokioExecutor::new())
                        .serve_connection_with_upgrades(io, service)
                        .await
                    {
                        debug!(%peer_addr, %err, "Ingress HTTPS connection closed");
                    }
                });
            }
        }));
    }

    // Task 3: Optional HTTP (:80) ACME HTTP-01 + HTTPS 301 redirect loop.
    if let Some((listener, _)) = http_listener {
        let base_r = domain_base.clone();
        let has_site = site_dir.is_some();
        let acme_root_r = acme_webroot.clone();
        let acme_proxy_r = acme_proxy_upstream.clone();
        let mut stop_r = stop_rx;
        tasks.push(tokio::spawn(async move {
            let sem = Arc::new(Semaphore::new(MAX_CONCURRENT_INGRESS_CLIENTS));
            loop {
                let accepted = tokio::select! {
                    changed = stop_r.changed() => {
                        if changed.is_err() || *stop_r.borrow() { break; }
                        continue;
                    }
                    res = listener.accept() => res,
                };
                let (tcp, _) = match accepted {
                    Ok(pair) => pair,
                    Err(_) => {
                        tokio::time::sleep(Duration::from_millis(50)).await;
                        continue;
                    }
                };
                let Ok(permit) = Arc::clone(&sem).try_acquire_owned() else {
                    drop(tcp);
                    continue;
                };
                let base_c = base_r.clone();
                let acme_root_c = acme_root_r.clone();
                let acme_proxy_c = acme_proxy_r.clone();
                tokio::spawn(async move {
                    let _permit = permit;
                    let io = TokioIo::new(tcp);
                    let svc = service_fn(move |req: Request<Incoming>| {
                        let base = base_c.clone();
                        let acme_root = acme_root_c.clone();
                        let acme_proxy = acme_proxy_c.clone();
                        async move {
                            let host = req
                                .headers()
                                .get(header::HOST)
                                .and_then(|v| v.to_str().ok())
                                .unwrap_or("");
                            if let Some(token) = extract_acme_challenge_token(req.uri().path()) {
                                if acme_root.is_some() || acme_proxy.is_some() {
                                    return Ok::<_, Infallible>(
                                        handle_acme_challenge(
                                            token,
                                            host,
                                            acme_root.as_deref(),
                                            acme_proxy.as_deref(),
                                        )
                                        .await,
                                    );
                                }
                            }
                            let pq = req
                                .uri()
                                .path_and_query()
                                .map(|p| p.as_str())
                                .unwrap_or("/");
                            if has_site {
                                if let Some(site_host) = match_site_host(host, &base) {
                                    let loc = format!("https://{site_host}{pq}");
                                    let resp = Response::builder()
                                        .status(StatusCode::MOVED_PERMANENTLY)
                                        .header(header::LOCATION, loc)
                                        .body(full_body(""))
                                        .unwrap();
                                    return Ok::<_, Infallible>(resp);
                                }
                            }
                            if let Some(slug) = extract_ingress_slug(host, &base) {
                                let loc = format!("https://{slug}.{base}{pq}");
                                let resp = Response::builder()
                                    .status(StatusCode::MOVED_PERMANENTLY)
                                    .header(header::LOCATION, loc)
                                    .body(full_body(""))
                                    .unwrap();
                                Ok::<_, Infallible>(resp)
                            } else {
                                Ok::<_, Infallible>(html_error_response(
                                    StatusCode::NOT_FOUND,
                                    "未找到该域名路由",
                                ))
                            }
                        }
                    });
                    let _ = server_http1::Builder::new().serve_connection(io, svc).await;
                });
            }
        }));
    }

    info!(
        domain_base = %domain_base,
        https_addr = %https_addr,
        http_addr = ?http_addr,
        cert = %cfg.cert_path.display(),
        "started wildcard public domain HTTPS Ingress"
    );

    Ok(RunningNodeIngress {
        domain_base,
        https_addr,
        http_addr,
        stop_tx,
        tasks,
    })
}

fn full_body(s: impl Into<Bytes>) -> BoxBody<Bytes, hyper::Error> {
    Full::new(s.into())
        .map_err(|never| match never {})
        .boxed()
}

fn html_error_response(status: StatusCode, msg: &str) -> Response<BoxBody<Bytes, hyper::Error>> {
    let title = format!("{} {}", status.as_u16(), status.canonical_reason().unwrap_or("Error"));
    let body = format!(
        "<!doctype html><html><head><meta charset=\"utf-8\"><title>{title}</title>\
         <style>body{{font-family:system-ui,sans-serif;max-width:560px;margin:12vh auto;padding:0 20px;color:#1f2937;}}\
         h1{{font-size:20px;margin-bottom:8px;}}p{{color:#4b5563;line-height:1.6;}}</style></head>\
         <body><h1>Astmora Ingress — {title}</h1><p>{msg}</p></body></html>"
    );
    Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, "text/html; charset=utf-8")
        .header(header::CACHE_CONTROL, "no-store")
        .body(full_body(body))
        .unwrap()
}

fn select_safe_self_ingress_addr(
    addrs: &[SocketAddr],
) -> Result<SocketAddr, &'static str> {
    if addrs.is_empty() {
        return Err("无法解析本机目标主机地址。");
    }
    // Reject the target if ANY resolved address falls into blocked SSRF ranges
    // (cloud metadata 169.254.0.0/16, link-local fe80::/10, 0.0.0.0/8, multicast, broadcast,
    // NAT64/SIIT transitions) or hits a protected local management port on loopback.
    for addr in addrs {
        let canonical = addr.ip().to_canonical();
        if astmora_mesh::forward::is_always_blocked_ssrf_ip(canonical) {
            return Err("拒绝访问受保护的内网链路本地或云元数据地址。");
        }
        if canonical.is_loopback() && astmora_mesh::forward::is_blocked_local_jump_port(addr.port())
        {
            return Err("拒绝访问受保护的本机管理端口。");
        }
    }
    Ok(addrs[0])
}

async fn resolve_and_connect_self_ingress(
    target_host: &str,
    target_port: u16,
) -> Result<tokio::net::TcpStream, (StatusCode, String)> {
    let resolved: Vec<SocketAddr> = match tokio::time::timeout(
        UPSTREAM_DIAL_TIMEOUT,
        tokio::net::lookup_host((target_host, target_port)),
    )
    .await
    {
        Ok(Ok(iter)) => iter.collect(),
        Ok(Err(err)) => {
            return Err((
                StatusCode::BAD_GATEWAY,
                format!("解析本机目标服务 {target_host}:{target_port} 失败：{err}"),
            ));
        }
        Err(_) => {
            return Err((StatusCode::GATEWAY_TIMEOUT, "解析本机目标服务地址超时。".to_owned()));
        }
    };
    let safe_addr = select_safe_self_ingress_addr(&resolved)
        .map_err(|msg| (StatusCode::FORBIDDEN, msg.to_owned()))?;
    match tokio::time::timeout(UPSTREAM_DIAL_TIMEOUT, tokio::net::TcpStream::connect(safe_addr))
        .await
    {
        Ok(Ok(s)) => {
            let _ = s.set_nodelay(true);
            Ok(s)
        }
        Ok(Err(err)) => Err((
            StatusCode::BAD_GATEWAY,
            format!("连接本机目标服务 {target_host}:{target_port} 失败：{err}"),
        )),
        Err(_) => Err((StatusCode::GATEWAY_TIMEOUT, "连接本机目标服务超时。".to_owned())),
    }
}

async fn handle_ingress_http(
    state: Arc<IngressState>,
    client_ip: IpAddr,
    mut req: Request<Incoming>,
) -> Response<BoxBody<Bytes, hyper::Error>> {
    let incoming_is_h2 = req.version() == Version::HTTP_2;
    let raw_host = req
        .headers()
        .get(header::HOST)
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned)
        .filter(|s| !s.trim().is_empty())
        .or_else(|| req.uri().authority().map(|a| a.as_str().to_owned()))
        .unwrap_or_default();

    if let Some(ref site_root) = state.site_dir {
        if match_site_host(&raw_host, &state.domain_base).is_some() {
            return serve_static_site(site_root, &req).await;
        }
    }

    let Some(slug) = extract_ingress_slug(&raw_host, &state.domain_base) else {
        return html_error_response(
            StatusCode::NOT_FOUND,
            "无效的子域名请求（请使用已分配的单层子域名访问）。",
        );
    };

    let route = match state.resolve_slug(&slug).await {
        Ok(Some(r)) if r.enabled => r,
        Ok(_) => {
            return html_error_response(
                StatusCode::NOT_FOUND,
                "该子域名尚未绑定或已关闭公网访问。",
            );
        }
        Err(err) => {
            warn!(%slug, %err, "Ingress Hub route resolve failed");
            return html_error_response(
                StatusCode::BAD_GATEWAY,
                "控制面路由查询暂时不可用，请稍后重试。",
            );
        }
    };

    let Ok(peer) = route.node_id.parse::<EndpointId>() else {
        return html_error_response(StatusCode::BAD_GATEWAY, "路由目标节点 ID 无效。");
    };

    let is_upgrade = !incoming_is_h2 && req.headers().contains_key(header::UPGRADE);
    let client_upgrade = if is_upgrade {
        Some(hyper::upgrade::on(&mut req))
    } else {
        None
    };

    // Strip only edge/internal-only spoofable headers (NEVER strip application auth headers
    // like `X-Astmora-Hub-Key`, `X-Astmora-Web-Token`, `X-Astmora-Node-Id`, or `X-Astmora-Signature`),
    // and stamp standard reverse-proxy headers.
    let headers = req.headers_mut();
    let to_strip: Vec<HeaderName> = headers
        .keys()
        .filter(|k| {
            let lower = k.as_str().to_ascii_lowercase();
            lower.starts_with("x-astmora-ingress-")
                || lower == "x-astmora-preview-proxy"
                || lower == "x-astmora-share-claim"
        })
        .cloned()
        .collect();
    for k in to_strip {
        headers.remove(k);
    }
    if !headers.contains_key(header::HOST) {
        if let Ok(v) = HeaderValue::from_str(&raw_host) {
            headers.insert(header::HOST, v);
        }
    }
    if let Ok(v) = HeaderValue::from_str(&raw_host) {
        headers.insert(HeaderName::from_static("x-forwarded-host"), v);
    }
    headers.insert(
        HeaderName::from_static("x-forwarded-proto"),
        HeaderValue::from_static("https"),
    );
    if let Ok(v) = HeaderValue::from_str(&client_ip.to_string()) {
        headers.insert(HeaderName::from_static("x-real-ip"), v.clone());
        headers.insert(HeaderName::from_static("x-forwarded-for"), v);
    }

    // Normalize HTTP/2 requests to origin-form HTTP/1.1 before forwarding to HTTP/1.1 upstreams.
    if incoming_is_h2 {
        *req.version_mut() = Version::HTTP_11;
        if req.uri().scheme().is_some() || req.uri().authority().is_some() {
            let pq = req
                .uri()
                .path_and_query()
                .map(|p| p.as_str())
                .unwrap_or("/");
            if let Ok(origin_uri) = pq.parse::<Uri>() {
                *req.uri_mut() = origin_uri;
            }
        }
    }

    // Fast-path when this edge node IS the target node (avoids QUIC self-dial loops, e.g.
    // `hub.astmora.ai -> server-184:16990` landing on `server-184` itself).
    if peer == state.node.node_id() {
        if route.target_kind != DomainRouteTargetKind::HttpPort || route.target_port == 0 {
            return html_error_response(
                StatusCode::SERVICE_UNAVAILABLE,
                "当前边缘节点不支持本机 web_ui 入口模式。",
            );
        }
        let target_host = if route.target_host.trim().is_empty() {
            "127.0.0.1".to_owned()
        } else {
            route.target_host.clone()
        };
        let local_stream = match resolve_and_connect_self_ingress(&target_host, route.target_port)
            .await
        {
            Ok(s) => s,
            Err((status, msg)) => return html_error_response(status, &msg),
        };
        return forward_to_io(
            &state,
            &route,
            local_stream,
            req,
            client_upgrade,
            incoming_is_h2,
        )
        .await;
    }

    let (purpose, fwd_host, fwd_port) = match route.target_kind {
        DomainRouteTargetKind::WebUi => (ForwardPurpose::Ingress, "127.0.0.1".to_owned(), 0u16),
        DomainRouteTargetKind::HttpPort => (
            ForwardPurpose::Jump,
            route.target_host.clone(),
            route.target_port,
        ),
    };

    let dial_res = tokio::time::timeout(UPSTREAM_DIAL_TIMEOUT, async {
        let (send, mut recv, pooled_conn) = open_forward_stream_pipelined_with_conn(
            &state.node,
            peer,
            &fwd_host,
            fwd_port,
            purpose,
            &[],
        )
        .await?;
        match await_forward_response(&mut recv).await {
            Ok(_) => Ok((send, recv)),
            Err(err) => {
                if err.contains("超时") {
                    state.node.retire_forward_conn(peer, &pooled_conn);
                }
                Err(err)
            }
        }
    })
    .await;

    let (send, recv) = match dial_res {
        Ok(Ok(streams)) => streams,
        Ok(Err(err)) => {
            debug!(%slug, node_id = %route.node_id, %err, "Ingress upstream dial rejected");
            let status = if err.contains("未启用") || err.contains("拒绝") || err.contains("关闭") {
                StatusCode::SERVICE_UNAVAILABLE
            } else {
                StatusCode::BAD_GATEWAY
            };
            return html_error_response(status, &format!("目标节点暂时不可达：{err}"));
        }
        Err(_) => {
            return html_error_response(
                StatusCode::GATEWAY_TIMEOUT,
                "连接目标内网设备超时，请确认设备在线。",
            );
        }
    };

    let bi = QuicBiIo::new(send, recv);
    forward_to_io(&state, &route, bi, req, client_upgrade, incoming_is_h2).await
}

fn strip_h2_forbidden_response_headers(headers: &mut hyper::HeaderMap) {
    headers.remove(header::CONNECTION);
    headers.remove(header::TRANSFER_ENCODING);
    headers.remove(header::UPGRADE);
    headers.remove(HeaderName::from_static("keep-alive"));
    headers.remove(HeaderName::from_static("proxy-connection"));
}

async fn forward_to_io<IO>(
    state: &IngressState,
    route: &DomainRouteView,
    io: IO,
    req: Request<Incoming>,
    client_upgrade: Option<hyper::upgrade::OnUpgrade>,
    incoming_is_h2: bool,
) -> Response<BoxBody<Bytes, hyper::Error>>
where
    IO: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    if route.target_kind == DomainRouteTargetKind::HttpPort && route.target_tls {
        let sni_host = if route.target_host.is_empty() {
            "localhost".to_owned()
        } else {
            route.target_host.clone()
        };
        let server_name = ServerName::try_from(sni_host)
            .unwrap_or_else(|_| ServerName::try_from("localhost".to_owned()).unwrap());
        match tokio::time::timeout(
            TLS_HANDSHAKE_TIMEOUT,
            state.upstream_tls_connector.connect(server_name, io),
        )
        .await
        {
            Ok(Ok(tls_bi)) => {
                proxy_http1_over_io(tls_bi, req, client_upgrade, incoming_is_h2).await
            }
            Ok(Err(err)) => html_error_response(
                StatusCode::BAD_GATEWAY,
                &format!("上游 HTTPS 握手失败：{err}"),
            ),
            Err(_) => html_error_response(StatusCode::GATEWAY_TIMEOUT, "上游 HTTPS 握手超时。"),
        }
    } else {
        proxy_http1_over_io(io, req, client_upgrade, incoming_is_h2).await
    }
}

async fn proxy_http1_over_io<IO>(
    io: IO,
    req: Request<Incoming>,
    client_upgrade: Option<hyper::upgrade::OnUpgrade>,
    incoming_is_h2: bool,
) -> Response<BoxBody<Bytes, hyper::Error>>
where
    IO: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let (mut sender, conn) = match hyper::client::conn::http1::Builder::new()
        .preserve_header_case(true)
        .handshake(TokioIo::new(io))
        .await
    {
        Ok(pair) => pair,
        Err(err) => {
            return html_error_response(
                StatusCode::BAD_GATEWAY,
                &format!("上游 HTTP 握手失败：{err}"),
            );
        }
    };
    tokio::spawn(async move {
        if let Err(err) = conn.with_upgrades().await {
            debug!(%err, "Ingress upstream HTTP/1 connection ended");
        }
    });

    let mut resp = match sender.send_request(req).await {
        Ok(r) => r,
        Err(err) => {
            return html_error_response(
                StatusCode::BAD_GATEWAY,
                &format!("转发请求到目标设备失败：{err}"),
            );
        }
    };

    if resp.status() == StatusCode::SWITCHING_PROTOCOLS {
        if let Some(client_up) = client_upgrade {
            let upstream_up = hyper::upgrade::on(&mut resp);
            tokio::spawn(async move {
                match tokio::try_join!(client_up, upstream_up) {
                    Ok((client_io, upstream_io)) => {
                        let mut c = TokioIo::new(client_io);
                        let mut u = TokioIo::new(upstream_io);
                        let _ = tokio::io::copy_bidirectional(&mut c, &mut u).await;
                    }
                    Err(err) => {
                        debug!(%err, "Ingress WebSocket upgrade tunnel ended");
                    }
                }
            });
        }
    } else if incoming_is_h2 {
        strip_h2_forbidden_response_headers(resp.headers_mut());
    }

    resp.map(|body| body.boxed())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extract_ingress_slug_handles_ports_case_and_rejects_nested() {
        assert_eq!(
            extract_ingress_slug("Home.Astmora.AI:443", "astmora.ai").as_deref(),
            Some("home")
        );
        assert_eq!(
            extract_ingress_slug("nas-home.astmora.ai.", "astmora.ai").as_deref(),
            Some("nas-home")
        );
        assert_eq!(extract_ingress_slug("astmora.ai", "astmora.ai"), None);
        assert_eq!(extract_ingress_slug("a.b.astmora.ai", "astmora.ai"), None);
        assert_eq!(extract_ingress_slug("home.other.com", "astmora.ai"), None);
        assert_eq!(extract_ingress_slug("[::1]:443", "astmora.ai"), None);
    }

    #[test]
    fn strip_h2_forbidden_headers_keeps_application_headers() {
        let mut map = hyper::HeaderMap::new();
        map.insert(header::CONNECTION, HeaderValue::from_static("keep-alive"));
        map.insert(header::TRANSFER_ENCODING, HeaderValue::from_static("chunked"));
        map.insert(header::UPGRADE, HeaderValue::from_static("websocket"));
        map.insert(HeaderName::from_static("keep-alive"), HeaderValue::from_static("timeout=5"));
        map.insert(header::CONTENT_ENCODING, HeaderValue::from_static("gzip"));
        map.insert(header::CONTENT_TYPE, HeaderValue::from_static("application/json"));

        strip_h2_forbidden_response_headers(&mut map);

        assert!(!map.contains_key(header::CONNECTION));
        assert!(!map.contains_key(header::TRANSFER_ENCODING));
        assert!(!map.contains_key(header::UPGRADE));
        assert!(!map.contains_key("keep-alive"));
        assert_eq!(map.get(header::CONTENT_ENCODING).unwrap(), "gzip");
        assert_eq!(map.get(header::CONTENT_TYPE).unwrap(), "application/json");
    }

    #[test]
    fn self_ingress_blocks_metadata_and_protected_loopback_ports() {
        let metadata: SocketAddr = "169.254.169.254:80".parse().unwrap();
        assert!(select_safe_self_ingress_addr(&[metadata]).is_err());

        let protected_local: SocketAddr = "127.0.0.1:8000".parse().unwrap();
        assert!(select_safe_self_ingress_addr(&[protected_local]).is_err());

        // Mixed DNS results must still reject if ANY address is SSRF-blocked.
        let safe_local: SocketAddr = "127.0.0.1:16880".parse().unwrap();
        assert!(select_safe_self_ingress_addr(&[safe_local, metadata]).is_err());
        assert_eq!(
            select_safe_self_ingress_addr(&[safe_local]).unwrap(),
            safe_local
        );
    }

    #[test]
    fn site_host_acme_token_and_static_path_traversal_guards() {
        assert_eq!(match_site_host("astmora.ai", "astmora.ai").as_deref(), Some("astmora.ai"));
        assert_eq!(
            match_site_host("WWW.ASTMORA.AI:443", "astmora.ai").as_deref(),
            Some("www.astmora.ai")
        );
        assert_eq!(match_site_host("hub.astmora.ai", "astmora.ai"), None);

        assert_eq!(
            extract_acme_challenge_token("/.well-known/acme-challenge/abc_123-XYZ"),
            Some("abc_123-XYZ")
        );
        assert_eq!(extract_acme_challenge_token("/.well-known/acme-challenge/../secret"), None);
        assert_eq!(extract_acme_challenge_token("/.well-known/acme-challenge/"), None);

        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("index.html"), "<h1>Astmora</h1>").unwrap();
        std::fs::create_dir_all(dir.path().join("assets")).unwrap();
        std::fs::write(dir.path().join("assets/app.js"), "console.log(1)").unwrap();

        let (idx, imm) = resolve_safe_static_file(dir.path(), "/").unwrap();
        assert!(idx.ends_with("index.html"));
        assert!(!imm);

        let (asset, imm_a) = resolve_safe_static_file(dir.path(), "/assets/app.js").unwrap();
        assert!(asset.ends_with("assets/app.js"));
        assert!(imm_a);

        // SPA fallback works for extensionless routes, 404 for missing assets, None for traversal.
        let (spa, _) = resolve_safe_static_file(dir.path(), "/download").unwrap();
        assert!(spa.ends_with("index.html"));
        assert!(resolve_safe_static_file(dir.path(), "/assets/missing.js").is_none());
        assert!(resolve_safe_static_file(dir.path(), "/../etc/passwd").is_none());
        assert!(resolve_safe_static_file(dir.path(), "/.env").is_none());
    }
}
