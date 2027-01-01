use std::{collections::HashMap, sync::Arc};

use astmora_mesh::proto::{
    AuthProvidersInfo, AuthRequest, AuthResponse, CreatePairInviteRequest,
    CreatePairInviteResponse, DeviceView, EmailCodeLoginRequest, HubInfoResponse, MeshPairUri,
    NodeAddrResponse, NodeListResponse, NodeSummary, OAuthPollRequest, OAuthPollResponse,
    OAuthStartRequest, OAuthStartResponse, PairInviteMode, PatchDeviceRequest, PeerGrantView,
    PeerGrantsResponse, PeerRelation, RedeemPairInviteRequest, RegisterAccountRequest,
    RegisterDeviceRequest, RevokeDeviceResponse, SendEmailCodeRequest, SendEmailCodeResponse,
    UpdateEndpointAddrRequest, HEADER_HUB_KEY, SCOPE_COMPUTE, SCOPE_CONTROL, SCOPE_GROUP,
    SCOPE_WORKBENCH, SCOPE_XFER,
};
use axum::{
    extract::{DefaultBodyLimit, Path, Query, Request, State},
    http::{HeaderMap, StatusCode},
    response::{Html, IntoResponse, Response},
    routing::{delete, get, patch, post, put},
    Json, Router,
};
use chrono::{Duration, Utc};
use iroh_base::SecretKey;
use rand::RngCore;
use serde::de::DeserializeOwned;
use serde_json::{json, Value};
use uuid::Uuid;

use crate::{
    api::{
        admin as admin_http,
        billing as billing_http,
        domain_routes as domain_routes_http,
        gateway as gateway_http,
        groups as groups_http,
        mesh_groups::{self as mesh_groups_http, InviteRateLimiter},
        store_packages as store_packages_http,
    },
    auth::{
        authenticate_device_signature, authenticate_session, constant_time_eq_secret,
        extract_bearer_token, hash_password_blocking, sha256_hex, verify_dummy_password_blocking,
        verify_password_blocking, verify_unregistered_device_signature, AuthError, NonceReplayCache,
        MAX_PASSWORD_BYTES,
    },
    blob_store::BlobStore,
    events::EventBellHub,
    mailer::{EmailMailer, MailerError},
    oauth::{render_oauth_callback_html, OAuthError, OAuthProvider, OAuthService},
    store::{
        AccountRecord, CreateAccountProfileInput, DeviceRecord, EnrollDeviceInput, HubStore,
        OAuthUpsertAccountInput, PeerGrantRecord, StoreError, UpsertDeviceInput,
    },
};

const MAX_DIRECT_ADDRS: usize = 32;
const MAX_RELAY_URL_LEN: usize = 512;

pub struct ClientIp(pub String);

fn configured_trusted_proxies() -> &'static [std::net::IpAddr] {
    static TRUSTED_PROXIES: std::sync::OnceLock<Vec<std::net::IpAddr>> = std::sync::OnceLock::new();
    TRUSTED_PROXIES.get_or_init(|| {
        std::env::var("ASTMORA_HUB_TRUSTED_PROXIES")
            .unwrap_or_default()
            .split(',')
            .filter_map(|s| s.trim().parse::<std::net::IpAddr>().ok())
            .map(|ip| ip.to_canonical())
            .collect()
    })
}

fn is_local_or_private_ip(ip: std::net::IpAddr) -> bool {
    match ip.to_canonical() {
        std::net::IpAddr::V4(v4) => v4.is_loopback() || v4.is_private() || v4.is_link_local(),
        std::net::IpAddr::V6(v6) => {
            let seg0 = v6.segments()[0];
            v6.is_loopback() || (seg0 & 0xfe00) == 0xfc00 || (seg0 & 0xffc0) == 0xfe80
        }
    }
}

fn is_trusted_proxy_ip(ip: std::net::IpAddr) -> bool {
    let canonical = ip.to_canonical();
    is_local_or_private_ip(canonical) || configured_trusted_proxies().contains(&canonical)
}

pub(crate) fn client_ip_from_extensions(extensions: &axum::http::Extensions) -> String {
    extensions
        .get::<axum::extract::ConnectInfo<std::net::SocketAddr>>()
        .map(|ci| ci.0.ip().to_string())
        .or_else(|| {
            extensions
                .get::<axum::extract::connect_info::MockConnectInfo<std::net::SocketAddr>>()
                .map(|ci| ci.0.ip().to_string())
        })
        .unwrap_or_else(|| "unknown".to_owned())
}

pub(crate) fn extract_client_ip_from_xff(
    xff: &str,
    is_trusted: impl Fn(std::net::IpAddr) -> bool,
) -> Option<String> {
    let parsed: Vec<std::net::IpAddr> = xff
        .split(',')
        .filter_map(|part| part.trim().parse::<std::net::IpAddr>().ok())
        .collect();
    if parsed.is_empty() {
        return None;
    }
    // Walk right-to-left (closest hop first) and strip trusted proxies so an external client
    // cannot spoof `X-Forwarded-For: 127.0.0.1` ahead of a proxy that appends `$remote_addr`.
    for ip in parsed.iter().rev() {
        if !is_trusted(*ip) {
            return Some(ip.to_canonical().to_string());
        }
    }
    // Every hop in XFF is a trusted/internal address; pick the rightmost (closest) hop.
    parsed.last().map(|ip| ip.to_canonical().to_string())
}

pub(crate) fn client_ip_from_parts(
    extensions: &axum::http::Extensions,
    headers: &HeaderMap,
) -> String {
    let direct_ip = extensions
        .get::<axum::extract::ConnectInfo<std::net::SocketAddr>>()
        .map(|ci| ci.0.ip())
        .or_else(|| {
            extensions
                .get::<axum::extract::connect_info::MockConnectInfo<std::net::SocketAddr>>()
                .map(|ci| ci.0.ip())
        });
    if let Some(peer) = direct_ip {
        if is_trusted_proxy_ip(peer) {
            if let Some(xff) = headers.get("x-forwarded-for").and_then(|v| v.to_str().ok()) {
                if let Some(resolved) = extract_client_ip_from_xff(xff, is_trusted_proxy_ip) {
                    return resolved;
                }
            }
            if let Some(xri) = headers.get("x-real-ip").and_then(|v| v.to_str().ok()) {
                let trimmed = xri.trim();
                if let Ok(ip) = trimmed.parse::<std::net::IpAddr>() {
                    return ip.to_canonical().to_string();
                }
            }
        }
        return peer.to_canonical().to_string();
    }
    "unknown".to_owned()
}

impl<S: Send + Sync> axum::extract::FromRequestParts<S> for ClientIp {
    type Rejection = std::convert::Infallible;

    async fn from_request_parts(
        parts: &mut axum::http::request::Parts,
        _state: &S,
    ) -> Result<Self, Self::Rejection> {
        Ok(Self(client_ip_from_parts(&parts.extensions, &parts.headers)))
    }
}

const SESSION_TTL_DAYS: i64 = 30;
const EMAIL_CODE_TTL_SECS: u64 = 600;
const EMAIL_CODE_COOLDOWN_SECS: u64 = 60;
const EMAIL_CODE_MAX_ATTEMPTS: u32 = 5;
const ALLOWED_SCOPES: &[&str] = &[
    SCOPE_WORKBENCH,
    SCOPE_XFER,
    SCOPE_GROUP,
    SCOPE_COMPUTE,
    SCOPE_CONTROL,
];

#[derive(Clone)]
pub struct AppState {
    pub store: Arc<dyn HubStore>,
    pub blobs: Arc<dyn BlobStore>,
    pub store_packages_dir: std::path::PathBuf,
    pub max_file_bytes: usize,
    pub replay_cache: NonceReplayCache,
    pub bell_hub: EventBellHub,
    pub signing_key: SecretKey,
    pub invite_rate_limiter: InviteRateLimiter,
    pub mailer: Arc<EmailMailer>,
    pub oauth: Arc<OAuthService>,
    pub require_email_register: bool,
    pub default_billing: astmora_mesh::proto::BillingPublicInfo,
    pub default_hubnet: astmora_mesh::proto::HubNetConfig,
    pub default_gateway: crate::store::GatewayBridgeConfig,
    pub gateway_http: reqwest::Client,
    pub gateway: crate::gateway::state::GatewayState,
    pub web_remote: crate::api::web_remote::WebRemoteGateway,
    pub relay_url: String,
    pub relay_quic_port: Option<u16>,
    pub relay_quic_cert_der_b64: Option<String>,
    pub public_hub_url: String,
    pub public_domain_base: String,
    pub allow_register: bool,
    pub allow_anonymous_enroll: bool,
    pub access_key: Option<String>,
    /// Optional separate Hub Admin / Global-Relay key (`ASTMORA_HUB_ADMIN_KEY`).
    /// When set without `access_key`, anonymous device enrollment remains open while admin
    /// endpoints and `scope=global` edge relay registration stay strictly authenticated.
    pub admin_key: Option<String>,
    /// Persisted Hub Admin Console username/password & session epoch (defaults to `admin` / `admin123`
    /// on first boot and can be changed self-service after login).
    pub admin_auth: Arc<std::sync::RwLock<crate::store::AdminCredentialsRecord>>,
    pub addr_ttl_secs: i64,
}

#[derive(Debug)]
pub struct ApiError {
    status: StatusCode,
    message: String,
    payload: Option<Value>,
}

impl ApiError {
    pub fn new(status: StatusCode, message: impl Into<String>) -> Self {
        Self {
            status,
            message: message.into(),
            payload: None,
        }
    }

    pub fn with_payload(status: StatusCode, message: impl Into<String>, payload: Value) -> Self {
        Self {
            status,
            message: message.into(),
            payload: Some(payload),
        }
    }
}

impl From<AuthError> for ApiError {
    fn from(err: AuthError) -> Self {
        match err {
            AuthError::Unauthorized(m) => Self::new(StatusCode::UNAUTHORIZED, m),
            AuthError::Forbidden(m) => Self::new(StatusCode::FORBIDDEN, m),
            AuthError::BadRequest(m) => Self::new(StatusCode::BAD_REQUEST, m),
            AuthError::TooManyRequests(m) => Self::new(StatusCode::TOO_MANY_REQUESTS, m),
            AuthError::Internal(m) => Self::new(StatusCode::INTERNAL_SERVER_ERROR, m),
        }
    }
}

impl From<StoreError> for ApiError {
    fn from(err: StoreError) -> Self {
        match err {
            StoreError::NotFound(m) => Self::new(StatusCode::NOT_FOUND, m),
            StoreError::Conflict(m) => Self::new(StatusCode::CONFLICT, m),
            StoreError::Forbidden(m) => Self::new(StatusCode::FORBIDDEN, m),
            StoreError::InvalidInput(m) => Self::new(StatusCode::BAD_REQUEST, m),
            StoreError::Storage(m) => Self::new(StatusCode::INTERNAL_SERVER_ERROR, m),
        }
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        if let Some(payload) = self.payload {
            return (self.status, Json(payload)).into_response();
        }
        (
            self.status,
            Json(json!({
                "error": self.status.canonical_reason().unwrap_or("error"),
                "message": self.message,
            })),
        )
            .into_response()
    }
}

pub fn build_router(state: AppState) -> Router {
    Router::new()
        .route("/", get(admin_http::serve_admin_ui))
        .route("/robots.txt", get(admin_http::serve_robots_txt))
        .route("/health", get(health))
        .route("/ready", get(ready))
        .route("/metrics", get(prometheus_metrics))
        .route("/admin", get(admin_http::serve_admin_ui))
        .route("/admin/", get(admin_http::serve_admin_ui))
        .route("/admin/{*path}", get(admin_http::serve_admin_asset))
        .route("/remote", get(admin_http::serve_admin_ui))
        .route("/remote/", get(admin_http::serve_admin_ui))
        .route("/remote/{*path}", get(admin_http::serve_admin_asset))
        .route("/api/v1/admin/auth/login", post(admin_http::admin_auth_login))
        .route("/api/v1/admin/auth/me", get(admin_http::admin_auth_me))
        .route(
            "/api/v1/admin/auth/credentials",
            put(admin_http::admin_update_credentials),
        )
        .route(
            "/api/v1/admin/auth/logout",
            post(admin_http::admin_auth_logout),
        )
        .route("/api/v1/hub/info", get(hub_info))
        .route("/api/v1/auth/register", post(register_account))
        .route("/api/v1/auth/login", post(login_account))
        .route("/api/v1/auth/logout", post(logout_account))
        .route("/api/v1/auth/password/reset", post(reset_password_with_email_code))
        .route("/api/v1/auth/me/export", get(export_my_account_data))
        .route("/api/v1/auth/me", axum::routing::delete(delete_my_account))
        .route("/api/v1/auth/email/send-code", post(send_email_code))
        .route("/api/v1/auth/email/login", post(login_with_email_code))
        .route(
            "/api/v1/auth/oauth/{provider}/start",
            post(oauth_start),
        )
        .route(
            "/api/v1/auth/oauth/{provider}/callback",
            get(oauth_callback),
        )
        .route("/api/v1/auth/oauth/poll", post(oauth_poll))
        .route("/api/v1/devices/register", post(register_device))
        .route("/api/v1/devices/enroll", post(enroll_device))
        .route(
            "/api/v1/devices/self/unbind",
            post(mesh_groups_http::unbind_self_device),
        )
        .route("/api/v1/devices/{node_id}", patch(patch_device))
        .route("/api/v1/devices/{node_id}/ip", patch(set_device_mesh_ip))
        .route("/api/v1/devices/{node_id}/domain", patch(set_device_mesh_domain))
        .route("/api/v1/devices/compact-ips", post(compact_mesh_ips))
        .route("/api/v1/devices/{node_id}/revoke", post(revoke_device))
        .route("/api/v1/nodes", get(list_nodes))
        .route("/api/v1/nodes/self/addr", put(publish_self_addr))
        .route("/api/v1/nodes/{node_id}/addr", get(resolve_node_addr))
        .route("/api/v1/hubnet/resolve", get(resolve_hubnet_peer))
        .route(
            "/api/v1/hubnet/apps",
            get(list_hub_market_apps).post(submit_hub_market_app),
        )
        .route("/api/v1/hubnet/apps/{id}", delete(withdraw_hub_market_app))
        .route(
            "/api/v1/hubnet/packages",
            get(store_packages_http::list_hub_store_packages)
                .post(store_packages_http::upload_hub_store_package)
                .layer(DefaultBodyLimit::max(
                    store_packages_http::MAX_STORE_PACKAGE_BYTES + 256 * 1024,
                )),
        )
        .route(
            "/api/v1/hubnet/packages/{app_id}/{version}/download",
            get(store_packages_http::download_hub_store_package),
        )
        .route(
            "/api/v1/hubnet/packages/{id}",
            delete(store_packages_http::withdraw_hub_store_package),
        )
        // Device Mesh Groups (Multi-Group Server-Managed Mesh)
        .route(
            "/api/v1/mesh-groups",
            get(mesh_groups_http::list_mesh_groups).post(mesh_groups_http::create_mesh_group),
        )
        .route(
            "/api/v1/mesh-groups/join",
            post(mesh_groups_http::join_mesh_group),
        )
        .route(
            "/api/v1/mesh-groups/{group_id}",
            get(mesh_groups_http::get_mesh_group)
                .patch(mesh_groups_http::update_mesh_group)
                .delete(mesh_groups_http::delete_mesh_group),
        )
        .route(
            "/api/v1/mesh-groups/{group_id}/invites",
            post(mesh_groups_http::create_mesh_group_invite),
        )
        .route(
            "/api/v1/mesh-groups/{group_id}/invites/{invite_id}",
            delete(mesh_groups_http::revoke_mesh_group_invite),
        )
        .route(
            "/api/v1/mesh-groups/{group_id}/members/{node_id}",
            patch(mesh_groups_http::update_mesh_group_member)
                .delete(mesh_groups_http::remove_mesh_group_member),
        )
        // Hub Admin Console & Management API (X-Astmora-Hub-Key / Bearer)
        .route("/api/v1/admin/overview", get(admin_http::admin_overview))
        .route("/api/v1/admin/accounts", get(admin_http::admin_list_accounts))
        .route(
            "/api/v1/admin/accounts/{account_id}/disable",
            post(admin_http::admin_set_account_disabled),
        )
        .route("/api/v1/admin/devices", get(admin_http::admin_list_devices))
        .route(
            "/api/v1/admin/devices/compact-ips",
            post(admin_http::admin_compact_mesh_ips),
        )
        .route(
            "/api/v1/admin/devices/{node_id}",
            delete(admin_http::admin_delete_device),
        )
        .route(
            "/api/v1/admin/devices/{node_id}/name",
            patch(admin_http::admin_rename_device),
        )
        .route(
            "/api/v1/admin/devices/{node_id}/ip",
            patch(admin_http::admin_set_device_mesh_ip),
        )
        .route(
            "/api/v1/admin/devices/{node_id}/domain",
            patch(admin_http::admin_set_device_mesh_domain),
        )
        .route(
            "/api/v1/admin/hubnet",
            get(admin_http::admin_get_hubnet_config).put(admin_http::admin_update_hubnet_config),
        )
        .route(
            "/api/v1/admin/market-apps",
            get(admin_http::admin_list_market_apps),
        )
        .route(
            "/api/v1/admin/market-apps/{id}/review",
            patch(admin_http::admin_review_market_app),
        )
        .route(
            "/api/v1/admin/market-apps/{id}",
            delete(admin_http::admin_delete_market_app),
        )
        .route(
            "/api/v1/admin/store-packages",
            get(store_packages_http::admin_list_store_packages),
        )
        .route(
            "/api/v1/admin/store-packages/{id}/review",
            patch(store_packages_http::admin_review_store_package),
        )
        .route(
            "/api/v1/admin/store-packages/{id}/download",
            get(store_packages_http::admin_download_store_package),
        )
        .route(
            "/api/v1/admin/store-packages/{id}",
            delete(store_packages_http::admin_delete_store_package),
        )
        .route(
            "/api/v1/admin/devices/{node_id}/revoke",
            post(admin_http::admin_revoke_device),
        )
        .route(
            "/api/v1/admin/devices/{node_id}/restore",
            post(admin_http::admin_restore_device),
        )
        .route("/api/v1/admin/relays", get(admin_http::admin_list_relays))
        .route(
            "/api/v1/admin/relays/{node_id}",
            delete(admin_http::admin_evict_relay),
        )
        .route(
            "/api/v1/admin/control-sessions",
            get(admin_http::admin_list_control_sessions),
        )
        .route(
            "/api/v1/admin/control-sessions/{session_id}",
            delete(admin_http::admin_revoke_control_session),
        )
        .route(
            "/api/v1/admin/audit-logs",
            get(admin_http::admin_list_audit_logs),
        )
        .route(
            "/api/v1/admin/mesh-groups",
            get(mesh_groups_http::admin_list_mesh_groups)
                .post(mesh_groups_http::admin_create_mesh_group),
        )
        .route(
            "/api/v1/admin/mesh-groups/{group_id}",
            delete(mesh_groups_http::admin_delete_mesh_group),
        )
        .route(
            "/api/v1/admin/mesh-groups/{group_id}/invites/rotate",
            post(admin_http::admin_rotate_mesh_group_invite),
        )
        .route(
            "/api/v1/admin/mesh-groups/{group_id}/members",
            post(mesh_groups_http::admin_add_mesh_group_member),
        )
        .route(
            "/api/v1/admin/mesh-groups/{group_id}/members/{node_id}",
            delete(mesh_groups_http::admin_remove_mesh_group_member),
        )
        // Standalone Remote Control Invites & Sessions (Zero Mesh Discovery)
        .route(
            "/api/v1/control/invites",
            get(mesh_groups_http::get_control_invites)
                .patch(mesh_groups_http::update_control_invite),
        )
        .route(
            "/api/v1/control/invites/refresh",
            post(mesh_groups_http::refresh_control_invite),
        )
        .route(
            "/api/v1/control/invites/redeem",
            post(mesh_groups_http::redeem_control_invite),
        )
        .route(
            "/api/v1/control/sessions",
            get(mesh_groups_http::list_control_sessions),
        )
        .route(
            "/api/v1/control/sessions/{session_id}",
            delete(mesh_groups_http::revoke_control_session),
        )
        // Host <-> Hub WebRTC P2P signaling & Browser Web Remote Control entry (`/remote`)
        .route(
            "/api/v1/control/webrtc/signal",
            post(crate::api::web_remote::host_post_webrtc_signal),
        )
        .route(
            "/api/v1/web-remote/config",
            get(crate::api::web_remote::get_web_remote_config),
        )
        .route(
            "/api/v1/web-remote/connect",
            post(crate::api::web_remote::web_remote_connect),
        )
        .route(
            "/api/v1/web-remote/sessions/{session_id}/signal",
            get(crate::api::web_remote::web_remote_signal_ws),
        )
        .route(
            "/api/v1/web-remote/sessions/{session_id}/stream",
            get(crate::api::web_remote::web_remote_fallback_stream_ws),
        )
        .route(
            "/api/v1/web-remote/sessions/{session_id}/invoke",
            post(crate::api::web_remote::web_remote_invoke),
        )
        .route(
            "/api/v1/web-remote/sessions/{session_id}",
            delete(crate::api::web_remote::web_remote_disconnect),
        )
        // Multi-Relay Registry (Peer-Contributed Server Hole-Punching & Relay)
        .route("/api/v1/relays", get(mesh_groups_http::list_relays))
        .route(
            "/api/v1/relays/self",
            put(mesh_groups_http::publish_self_relay).delete(mesh_groups_http::delete_self_relay),
        )
        .route(
            "/api/v1/relays/authorize/{node_id}",
            get(mesh_groups_http::authorize_relay_peer),
        )
        // Read-only official App Store & Plugin Market Git Smart-HTTP mirror proxy
        .route(
            "/store/{*path}",
            get(proxy_store_mirror)
                .post(proxy_store_mirror)
                .layer(DefaultBodyLimit::max(16 * 1024 * 1024)),
        )
        // Wildcard Public Domain Ingress Routes (`<slug>.<public_domain_base>`)
        .route(
            "/api/v1/domain-routes",
            get(domain_routes_http::list_domain_routes)
                .post(domain_routes_http::create_domain_route),
        )
        .route(
            "/api/v1/domain-routes/{id}",
            patch(domain_routes_http::update_domain_route)
                .delete(domain_routes_http::delete_domain_route),
        )
        .route(
            "/api/v1/domain-routes/resolve/{slug}",
            get(domain_routes_http::resolve_domain_route),
        )
        .route(
            "/api/v1/admin/domain-routes",
            get(domain_routes_http::admin_list_domain_routes)
                .post(domain_routes_http::admin_create_domain_route),
        )
        .route(
            "/api/v1/admin/domain-routes/{id}",
            patch(domain_routes_http::admin_update_domain_route)
                .delete(domain_routes_http::admin_delete_domain_route),
        )
        .route("/api/v1/peers/invites", post(create_pair_invite))
        .route("/api/v1/peers/invites/redeem", post(redeem_pair_invite))
        .route("/api/v1/peers/grants", get(list_grants))
        .route("/api/v1/peers/grants/{grant_id}", delete(revoke_grant))
        // Phase 2: Agent Collaboration Groups & Lightweight Bell WebSocket
        .route("/api/v1/events", get(groups_http::ws_events))
        .route(
            "/api/v1/groups",
            get(groups_http::list_groups).post(groups_http::create_group),
        )
        .route(
            "/api/v1/groups/{group_id}",
            get(groups_http::get_group)
                .patch(groups_http::update_group)
                .delete(groups_http::delete_group),
        )
        .route(
            "/api/v1/groups/{group_id}/members",
            get(groups_http::list_group_members),
        )
        .route(
            "/api/v1/groups/{group_id}/members/{node_id}",
            patch(groups_http::update_group_member).delete(groups_http::remove_group_member),
        )
        .route(
            "/api/v1/groups/{group_id}/agents",
            get(groups_http::list_group_agents).post(groups_http::add_group_agent),
        )
        .route(
            "/api/v1/groups/{group_id}/agents/{node_id}/{agent_id}",
            patch(groups_http::update_group_agent).delete(groups_http::remove_group_agent),
        )
        .route(
            "/api/v1/groups/{group_id}/files",
            get(groups_http::list_group_files)
                .post(groups_http::upload_group_file)
                .layer(DefaultBodyLimit::max(state.max_file_bytes + 256 * 1024)),
        )
        .route(
            "/api/v1/groups/{group_id}/files/{file_id}",
            get(groups_http::download_group_file).delete(groups_http::delete_group_file),
        )
        .route(
            "/api/v1/groups/{group_id}/join-requests",
            get(groups_http::list_join_requests).post(groups_http::create_join_request),
        )
        .route(
            "/api/v1/groups/{group_id}/join-requests/{request_id}/review",
            post(groups_http::review_join_request),
        )
        .route(
            "/api/v1/groups/{group_id}/events",
            get(groups_http::pull_group_events).post(groups_http::post_group_event),
        )
        .route(
            "/api/v1/groups/{group_id}/typing",
            post(groups_http::post_group_typing),
        )
        .route(
            "/api/v1/groups/{group_id}/summaries",
            post(groups_http::post_group_summary),
        )
        .route(
            "/api/v1/groups/{group_id}/tasks",
            get(groups_http::list_group_tasks).post(groups_http::create_group_task),
        )
        .route(
            "/api/v1/groups/{group_id}/tasks/{task_id}/claim",
            post(groups_http::claim_group_task),
        )
        .route(
            "/api/v1/groups/{group_id}/tasks/{task_id}/submit",
            post(groups_http::submit_group_task),
        )
        .route(
            "/api/v1/groups/{group_id}/tasks/{task_id}/review",
            post(groups_http::review_group_task),
        )
        .route(
            "/api/v1/billing/plans",
            get(billing_http::get_public_billing_plans),
        )
        .route(
            "/api/v1/billing/entitlement",
            get(billing_http::get_account_entitlement),
        )
        .route(
            "/api/v1/billing/checkout",
            post(billing_http::billing_checkout),
        )
        .route(
            "/api/v1/billing/gateway",
            get(gateway_http::get_account_gateway),
        )
        .route(
            "/api/v1/internal/billing/consume",
            post(gateway_http::internal_consume_credits),
        )
        .route(
            "/api/v1/admin/gateway",
            get(gateway_http::admin_get_gateway).put(gateway_http::admin_update_gateway),
        )
        .route(
            "/api/v1/admin/gateway/upstreams",
            put(gateway_http::admin_update_embedded_gateway),
        )
        .route(
            "/api/v1/admin/gateway/upstreams/probe-models",
            post(gateway_http::admin_probe_upstream_models),
        )
        .route(
            "/api/v1/admin/gateway/upstreams/{name}/toggle",
            post(gateway_http::admin_toggle_gateway_upstream),
        )
        .route(
            "/api/v1/admin/gateway/upstreams/{name}/test",
            post(gateway_http::admin_test_gateway_upstream),
        )
        .route(
            "/api/v1/admin/gateway/routes/{model}",
            put(gateway_http::admin_set_model_route),
        )
        .route(
            "/api/v1/admin/gateway/keys",
            get(gateway_http::admin_list_gateway_keys)
                .post(gateway_http::admin_create_gateway_key),
        )
        .route(
            "/api/v1/admin/gateway/keys/{id}",
            delete(gateway_http::admin_revoke_gateway_key),
        )
        .route(
            "/api/v1/admin/gateway/quotas",
            get(gateway_http::admin_list_gateway_quotas),
        )
        .route(
            "/api/v1/admin/gateway/alerts/test",
            post(gateway_http::admin_test_gateway_alert_webhook),
        )
        .route(
            "/api/v1/admin/gateway/models/scan",
            post(gateway_http::admin_scan_embedded_models),
        )
        .route(
            "/api/v1/admin/gateway/import-yaml",
            post(gateway_http::admin_import_gateway_yaml),
        )
        .route(
            "/api/v1/admin/gateway/logs",
            get(gateway_http::admin_list_gateway_logs),
        )
        .route(
            "/api/v1/admin/gateway/logs/{id}",
            get(gateway_http::admin_get_gateway_log_detail),
        )
        .route(
            "/api/v1/admin/billing/config",
            get(billing_http::admin_get_billing_config)
                .put(billing_http::admin_update_billing_config),
        )
        .route(
            "/api/v1/admin/billing/plans",
            get(billing_http::admin_list_billing_plans),
        )
        .route(
            "/api/v1/admin/billing/plans/{plan_id}",
            put(billing_http::admin_upsert_billing_plan),
        )
        .route(
            "/api/v1/admin/accounts/{account_id}/subscription",
            put(billing_http::admin_set_account_subscription),
        )
        .route(
            "/api/v1/admin/accounts/{account_id}/credits",
            get(billing_http::admin_list_account_credits)
                .post(billing_http::admin_adjust_account_credits),
        )
        .route(
            "/api/v1/admin/enterprise/license",
            get(billing_http::admin_get_enterprise_license)
                .post(billing_http::admin_install_enterprise_license)
                .delete(billing_http::admin_delete_enterprise_license),
        )
        .with_state(state.clone())
        .merge(crate::gateway::client_gateway_routes(state.gateway.clone()))
        .layer(axum::middleware::from_fn(gzip_and_transport_headers_middleware))
        .layer(axum::middleware::from_fn(request_id_middleware))
        .layer(billing_http::build_hub_cors_layer())
}

async fn gzip_and_transport_headers_middleware(
    req: Request,
    next: axum::middleware::Next,
) -> Response {
    use axum::body::HttpBody as _;
    use axum::http::{header, HeaderValue};
    use flate2::{write::GzEncoder, Compression};
    use std::io::Write as _;

    let is_https = req
        .headers()
        .get("x-forwarded-proto")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.trim().eq_ignore_ascii_case("https"));
    let wants_gzip = req
        .headers()
        .get(header::ACCEPT_ENCODING)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|raw| {
            raw.split(',').any(|part| {
                let enc = part.split(';').next().unwrap_or("").trim();
                enc.eq_ignore_ascii_case("gzip") && !part.contains("q=0")
            })
        });

    let mut resp = next.run(req).await;

    if is_https {
        resp.headers_mut().insert(
            header::STRICT_TRANSPORT_SECURITY,
            HeaderValue::from_static("max-age=31536000; includeSubDomains"),
        );
    }

    if !wants_gzip
        || resp.status() != StatusCode::OK
        || resp.headers().contains_key(header::CONTENT_ENCODING)
    {
        return resp;
    }

    let content_type = resp
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    let compressible = (content_type.starts_with("application/json")
        || content_type.starts_with("text/plain")
        || content_type.starts_with("text/html")
        || content_type.starts_with("application/javascript")
        || content_type.starts_with("text/css")
        || content_type.starts_with("image/svg+xml"))
        && !content_type.starts_with("text/event-stream");
    if !compressible {
        return resp;
    }

    // Only compress fixed-size in-memory bodies so SSE / streaming endpoints are never buffered.
    let Some(exact_len) = resp.body().size_hint().exact() else {
        return resp;
    };
    if !(1024..=16 * 1024 * 1024).contains(&exact_len) {
        return resp;
    }

    let (mut parts, body) = resp.into_parts();
    let Ok(raw) = axum::body::to_bytes(body, 16 * 1024 * 1024).await else {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    };
    let mut encoder = GzEncoder::new(Vec::with_capacity(raw.len() / 3), Compression::fast());
    if encoder.write_all(&raw).is_ok() {
        if let Ok(compressed) = encoder.finish() {
            if compressed.len() < raw.len() {
                parts.headers.remove(header::CONTENT_LENGTH);
                parts.headers.insert(
                    header::CONTENT_ENCODING,
                    HeaderValue::from_static("gzip"),
                );
                parts
                    .headers
                    .append(header::VARY, HeaderValue::from_static("Accept-Encoding"));
                return Response::from_parts(parts, axum::body::Body::from(compressed));
            }
        }
    }
    Response::from_parts(parts, axum::body::Body::from(raw))
}

async fn request_id_middleware(
    req: Request,
    next: axum::middleware::Next,
) -> Response {
    let req_id = req
        .headers()
        .get("x-request-id")
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty() && s.len() <= 128 && s.is_ascii())
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| Uuid::new_v4().to_string());
    let mut resp = next.run(req).await;
    if let Ok(val) = axum::http::HeaderValue::from_str(&req_id) {
        resp.headers_mut().insert(
            axum::http::header::HeaderName::from_static("x-request-id"),
            val,
        );
    }
    resp
}

async fn proxy_store_mirror(
    Path(path): Path<String>,
    req: Request,
) -> Response {
    let query = req.uri().query().unwrap_or("");
    if path.split('/').any(|seg| seg == "..")
        || path.contains("git-receive-pack")
        || query.contains("git-receive-pack")
    {
        return (StatusCode::FORBIDDEN, "Read-only mirror").into_response();
    }
    let upstream_base = std::env::var("ASTMORA_STORE_MIRROR_UPSTREAM")
        .ok()
        .map(|s| s.trim().trim_end_matches('/').to_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "http://127.0.0.1:16896".to_owned());
    let target_url = if query.is_empty() {
        format!("{upstream_base}/{path}")
    } else {
        format!("{upstream_base}/{path}?{query}")
    };

    static STORE_HTTP: std::sync::OnceLock<reqwest::Client> = std::sync::OnceLock::new();
    let client = STORE_HTTP.get_or_init(|| {
        reqwest::Client::builder()
            .no_proxy()
            .timeout(std::time::Duration::from_secs(120))
            .build()
            .expect("build store mirror proxy client")
    });

    let method = req.method().clone();
    let req_headers = req.headers().clone();
    let body_bytes = match axum::body::to_bytes(req.into_body(), 16 * 1024 * 1024).await {
        Ok(b) => b,
        Err(_) => return (StatusCode::PAYLOAD_TOO_LARGE, "Payload too large").into_response(),
    };

    let mut out_req = client.request(method, &target_url);
    for name in [
        "content-type",
        "accept",
        "accept-encoding",
        "git-protocol",
        "user-agent",
        "content-encoding",
    ] {
        if let Some(val) = req_headers.get(name) {
            out_req = out_req.header(name, val);
        }
    }
    if !body_bytes.is_empty() {
        out_req = out_req.body(body_bytes);
    }

    let upstream_resp = match out_req.send().await {
        Ok(r) => r,
        Err(e) => {
            tracing::warn!(error = %e, target = %target_url, "store mirror upstream error");
            return (StatusCode::BAD_GATEWAY, "Store mirror unavailable").into_response();
        }
    };

    let status = upstream_resp.status();
    let resp_headers = upstream_resp.headers().clone();
    let resp_bytes = match upstream_resp.bytes().await {
        Ok(b) => b,
        Err(e) => {
            tracing::warn!(error = %e, "store mirror body read failed");
            return (StatusCode::BAD_GATEWAY, "Store mirror read error").into_response();
        }
    };

    let mut builder = Response::builder().status(status);
    for (k, v) in resp_headers.iter() {
        let lower = k.as_str().to_ascii_lowercase();
        if matches!(
            lower.as_str(),
            "content-type" | "cache-control" | "pragma" | "expires" | "etag"
        ) {
            builder = builder.header(k, v);
        }
    }
    builder
        .body(axum::body::Body::from(resp_bytes))
        .unwrap_or_else(|_| (StatusCode::INTERNAL_SERVER_ERROR, "Response build error").into_response())
}

async fn health() -> Json<Value> {
    Json(json!({ "ok": true, "service": "astmora-hub" }))
}

async fn ready(State(state): State<AppState>) -> Response {
    match state.store.health_check().await {
        Ok(()) => (
            StatusCode::OK,
            Json(json!({ "ok": true, "service": "astmora-hub", "db": "ok" })),
        )
            .into_response(),
        Err(err) => (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({
                "ok": false,
                "service": "astmora-hub",
                "db": "error",
                "error": err.to_string(),
            })),
        )
            .into_response(),
    }
}

async fn prometheus_metrics(
    State(state): State<AppState>,
    ClientIp(client_ip): ClientIp,
    headers: HeaderMap,
) -> Response {
    let is_local = client_ip
        .parse::<std::net::IpAddr>()
        .is_ok_and(is_local_or_private_ip);
    if !is_local {
        let metrics_token_ok = std::env::var("ASTMORA_HUB_METRICS_TOKEN")
            .ok()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
            .is_some_and(|expected| {
                extract_bearer_token(&headers)
                    .as_deref()
                    .is_some_and(|tok| constant_time_eq_secret(tok.trim(), &expected))
            });
        let admin_ok =
            crate::api::mesh_groups::verify_hub_admin_key(&state, &headers, &client_ip).is_ok();
        if !metrics_token_ok && !admin_ok {
            return (
                StatusCode::UNAUTHORIZED,
                "metrics endpoint requires internal network access or admin token",
            )
                .into_response();
        }
    }

    let db_ready = if state.store.health_check().await.is_ok() {
        1
    } else {
        0
    };
    let online_nodes = state
        .store
        .list_online_node_ids(Utc::now())
        .await
        .map(|v| v.len())
        .unwrap_or(0);
    let ws_conns = state.bell_hub.active_connection_count();
    let body = format!(
        "# HELP astmora_hub_up Whether astmora-hub HTTP server is running.\n\
         # TYPE astmora_hub_up gauge\n\
         astmora_hub_up 1\n\
         # HELP astmora_hub_db_ready Whether SQLite backing store passed health check.\n\
         # TYPE astmora_hub_db_ready gauge\n\
         astmora_hub_db_ready {db_ready}\n\
         # HELP astmora_hub_online_nodes Number of online registered mesh nodes.\n\
         # TYPE astmora_hub_online_nodes gauge\n\
         astmora_hub_online_nodes {online_nodes}\n\
         # HELP astmora_hub_ws_connections Active WebSocket bell connections.\n\
         # TYPE astmora_hub_ws_connections gauge\n\
         astmora_hub_ws_connections {ws_conns}\n"
    );
    (
        StatusCode::OK,
        [(
            axum::http::header::CONTENT_TYPE,
            "text/plain; version=0.0.4; charset=utf-8",
        )],
        body,
    )
        .into_response()
}

async fn hub_info(State(state): State<AppState>) -> Json<HubInfoResponse> {
    let extra_relays = state
        .store
        .list_global_relays(Utc::now())
        .await
        .unwrap_or_default();
    let billing = billing_http::resolve_billing_config(&state).await;
    let hubnet = state
        .store
        .get_hubnet_config(&state.default_hubnet)
        .await
        .unwrap_or_else(|_| state.default_hubnet.clone());
    let auth_providers = AuthProvidersInfo {
        password: true,
        email_code: state.mailer.is_configured(),
        google: state.oauth.google_enabled(),
        github: state.oauth.github_enabled(),
        require_email_register: state.require_email_register,
    };
    Json(HubInfoResponse {
        version: env!("CARGO_PKG_VERSION").to_owned(),
        relay_url: state.relay_url,
        relay_quic_port: state.relay_quic_port,
        relay_quic_cert_der_b64: state.relay_quic_cert_der_b64,
        addr_ttl_secs: state.addr_ttl_secs,
        allow_register: state.allow_register,
        anonymous_enroll: state.allow_anonymous_enroll,
        requires_hub_key: state.access_key.is_some(),
        blob_backend: state.blobs.backend_name().to_owned(),
        max_file_bytes: Some(state.max_file_bytes as u64),
        hub_signing_key: Some(state.signing_key.public().to_string()),
        extra_relays,
        auth_providers,
        edition: billing.edition,
        billing,
        web_remote_url: state.web_remote.enabled().then(|| {
            format!("{}/remote", state.public_hub_url.trim_end_matches('/'))
        }),
        hubnet,
    })
}

fn normalize_handle(raw: &str) -> Result<String, ApiError> {
    let trimmed = raw.trim().to_ascii_lowercase();
    if trimmed.is_empty()
        || trimmed.len() > 64
        || !trimmed
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-' | b'@'))
    {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "invalid account handle",
        ));
    }
    Ok(trimmed)
}

fn normalize_email(raw: &str) -> Result<String, ApiError> {
    let trimmed = raw.trim().to_ascii_lowercase();
    if trimmed.len() < 5 || trimmed.len() > 254 {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "请输入有效的邮箱地址",
        ));
    }
    if trimmed
        .chars()
        .any(|c| c.is_control() || c.is_whitespace())
    {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "邮箱地址格式不正确",
        ));
    }
    let Some((local, domain)) = trimmed.split_once('@') else {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "请输入有效的邮箱地址",
        ));
    };
    if local.is_empty()
        || local.len() > 64
        || domain.is_empty()
        || domain.contains('@')
        || !domain.contains('.')
        || domain.starts_with('.')
        || domain.ends_with('.')
        || domain.contains("..")
    {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "请输入有效的邮箱地址",
        ));
    }
    Ok(trimmed)
}

fn normalize_email_code(raw: &str) -> Result<String, ApiError> {
    let digits: String = raw.trim().chars().filter(|c| !c.is_whitespace()).collect();
    if digits.len() != 6 || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "请输入 6 位数字邮箱验证码",
        ));
    }
    Ok(digits)
}

fn generate_six_digit_code() -> String {
    // Rejection sampling for uniform distribution over 0..1_000_000.
    const BOUND: u32 = 1_000_000;
    const LIMIT: u32 = u32::MAX - (u32::MAX % BOUND);
    loop {
        let mut bytes = [0u8; 4];
        rand::rngs::OsRng.fill_bytes(&mut bytes);
        let n = u32::from_le_bytes(bytes);
        if n < LIMIT {
            return format!("{:06}", n % BOUND);
        }
    }
}

fn hash_email_code(email: &str, code: &str) -> String {
    sha256_hex(&format!("astmora-email-code:v1:{email}:{code}"))
}

fn generate_random_token(prefix: &str) -> String {
    let mut bytes = [0u8; 24];
    rand::rngs::OsRng.fill_bytes(&mut bytes);
    format!(
        "{prefix}{}",
        astmora_mesh::proto::hex_lower(&bytes)
    )
}

async fn issue_session_response(
    store: &dyn HubStore,
    acc: AccountRecord,
) -> Result<AuthResponse, ApiError> {
    let token = generate_random_token("ahub_");
    let exp = Utc::now() + Duration::days(SESSION_TTL_DAYS);
    store
        .create_session(&sha256_hex(&token), &acc.id, exp)
        .await?;
    Ok(AuthResponse {
        account_id: acc.id,
        handle: acc.handle,
        email: acc.email,
        display_name: acc.display_name,
        avatar_url: acc.avatar_url,
        session_token: token,
        expires_at: exp.to_rfc3339(),
    })
}

async fn send_email_code(
    State(state): State<AppState>,
    ClientIp(ip): ClientIp,
    Json(body): Json<SendEmailCodeRequest>,
) -> Result<Json<SendEmailCodeResponse>, ApiError> {
    if !state.mailer.is_configured() {
        return Err(ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "当前 Hub 尚未配置邮箱发信服务（请配置 SMTP 或 Resend）",
        ));
    }
    let email = normalize_email(&body.email)?;
    let purpose = match body
        .purpose
        .as_deref()
        .map(|s| s.trim().to_ascii_lowercase())
        .as_deref()
    {
        Some("register") => "register",
        _ => "login",
    };

    if state.invite_rate_limiter.check("email_code", &ip).is_err() {
        return Err(ApiError::new(
            StatusCode::TOO_MANY_REQUESTS,
            "请求过于频繁，请稍后再试",
        ));
    }
    state.invite_rate_limiter.record_failure("email_code", &ip);

    if purpose == "register" && !state.allow_register {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "当前 Hub 已关闭新账号注册",
        ));
    }
    if purpose == "register" && state.store.get_account_by_email(&email).await?.is_some() {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "该邮箱已注册，请直接登录",
        ));
    }

    let code = generate_six_digit_code();
    let code_hash = hash_email_code(&email, &code);
    let now = Utc::now();
    let expires_at = now + Duration::seconds(EMAIL_CODE_TTL_SECS as i64);
    if let Some(wait_secs) = state
        .store
        .create_email_verification_code(
            &email,
            purpose,
            &code_hash,
            now,
            expires_at,
            EMAIL_CODE_COOLDOWN_SECS,
        )
        .await?
    {
        return Err(ApiError::new(
            StatusCode::TOO_MANY_REQUESTS,
            format!("验证码发送过于频繁，请在 {wait_secs} 秒后重试"),
        ));
    }

    state
        .mailer
        .send_verification_code(&email, &code, purpose, EMAIL_CODE_TTL_SECS / 60)
        .await
        .map_err(|err| match err {
            MailerError::NotConfigured => ApiError::new(
                StatusCode::SERVICE_UNAVAILABLE,
                "当前 Hub 尚未配置邮箱发信服务",
            ),
            MailerError::InvalidConfig(m) | MailerError::Delivery(m) => {
                tracing::error!(email = %email, error = %m, "failed to deliver verification email");
                ApiError::new(
                    StatusCode::BAD_GATEWAY,
                    format!("验证码邮件发送失败：{m}"),
                )
            }
        })?;

    Ok(Json(SendEmailCodeResponse {
        ok: true,
        expires_in_secs: EMAIL_CODE_TTL_SECS,
        cooldown_secs: EMAIL_CODE_COOLDOWN_SECS,
        debug_code: state.mailer.dev_echo_code().then_some(code),
    }))
}

async fn login_with_email_code(
    State(state): State<AppState>,
    ClientIp(client_ip): ClientIp,
    Json(body): Json<EmailCodeLoginRequest>,
) -> Result<Json<AuthResponse>, ApiError> {
    state
        .invite_rate_limiter
        .check_limit("auth_email_login", &client_ip, 20)?;
    let email = normalize_email(&body.email)?;
    let code = normalize_email_code(&body.code)?;
    let code_hash = hash_email_code(&email, &code);
    let verified = state
        .store
        .verify_and_consume_email_code(
            &email,
            Some("login"),
            &code_hash,
            Utc::now(),
            EMAIL_CODE_MAX_ATTEMPTS,
        )
        .await?;
    if !verified {
        state
            .invite_rate_limiter
            .record_failure("auth_email_login", &client_ip);
        return Err(ApiError::new(
            StatusCode::UNAUTHORIZED,
            "验证码无效或已过期，请重新获取",
        ));
    }
    state
        .invite_rate_limiter
        .clear("auth_email_login", &client_ip);

    let preferred_handle = match body
        .handle
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(h) => Some(normalize_handle(h)?),
        None => None,
    };
    let password_hash = match body.password.filter(|p| !p.is_empty()) {
        Some(pw) => {
            if pw.len() < 6 {
                return Err(ApiError::new(
                    StatusCode::BAD_REQUEST,
                    "password must be at least 6 characters",
                ));
            }
            if pw.len() > MAX_PASSWORD_BYTES {
                return Err(ApiError::new(
                    StatusCode::BAD_REQUEST,
                    format!("password must be at most {MAX_PASSWORD_BYTES} bytes"),
                ));
            }
            Some(hash_password_blocking(pw).await?)
        }
        None => None,
    };

    let acc = state
        .store
        .find_or_create_email_account(
            &email,
            preferred_handle,
            password_hash,
            state.allow_register,
        )
        .await?;
    let resp = issue_session_response(state.store.as_ref(), acc).await?;
    Ok(Json(resp))
}

async fn register_account(
    State(state): State<AppState>,
    ClientIp(client_ip): ClientIp,
    Json(body): Json<RegisterAccountRequest>,
) -> Result<Json<AuthResponse>, ApiError> {
    if !state.allow_register {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "account registration is disabled on this hub",
        ));
    }
    billing_http::enforce_enterprise_seat_quota(&state).await?;
    state
        .invite_rate_limiter
        .check_limit("auth_register", &client_ip, 60)?;
    state
        .invite_rate_limiter
        .record_failure("auth_register", &client_ip);
    if body.password.len() < 6 {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "password must be at least 6 characters",
        ));
    }
    if body.password.len() > MAX_PASSWORD_BYTES {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            format!("password must be at most {MAX_PASSWORD_BYTES} bytes"),
        ));
    }

    let clean_email = match body
        .email
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(raw_email) => {
            let email = normalize_email(raw_email)?;
            let code_raw = body.code.as_deref().ok_or_else(|| {
                ApiError::new(StatusCode::BAD_REQUEST, "请输入邮箱验证码")
            })?;
            let code = normalize_email_code(code_raw)?;
            let code_hash = hash_email_code(&email, &code);
            let verified = state
                .store
                .verify_and_consume_email_code(
                    &email,
                    None,
                    &code_hash,
                    Utc::now(),
                    EMAIL_CODE_MAX_ATTEMPTS,
                )
                .await?;
            if !verified {
                return Err(ApiError::new(
                    StatusCode::UNAUTHORIZED,
                    "邮箱验证码无效或已过期，请重新获取",
                ));
            }
            Some(email)
        }
        None => {
            if state.require_email_register {
                return Err(ApiError::new(
                    StatusCode::BAD_REQUEST,
                    "请填写邮箱地址并通过邮箱验证码完成注册",
                ));
            }
            None
        }
    };

    let explicit_handle = match body
        .handle
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(h) => Some(normalize_handle(h)?),
        None => {
            if clean_email.is_none() {
                return Err(ApiError::new(
                    StatusCode::BAD_REQUEST,
                    "请输入用户名或邮箱地址",
                ));
            }
            None
        }
    };
    let display_name = body
        .display_name
        .map(|s| s.trim().chars().take(64).collect::<String>())
        .filter(|s| !s.is_empty());

    let id = format!("acc_{}", &Uuid::new_v4().simple().to_string()[..16]);
    let pw_hash = hash_password_blocking(body.password).await?;
    let email_verified = clean_email.is_some();
    let acc = state
        .store
        .create_account_with_profile(CreateAccountProfileInput {
            id,
            handle: explicit_handle,
            password_hash: pw_hash,
            email: clean_email,
            email_verified,
            display_name,
            avatar_url: None,
        })
        .await?;

    let resp = issue_session_response(state.store.as_ref(), acc).await?;
    Ok(Json(resp))
}

async fn login_account(
    State(state): State<AppState>,
    ClientIp(client_ip): ClientIp,
    Json(body): Json<AuthRequest>,
) -> Result<Json<AuthResponse>, ApiError> {
    state
        .invite_rate_limiter
        .check_limit("auth_login", &client_ip, 20)?;
    let ident = body.handle.trim().to_ascii_lowercase();
    if ident.is_empty() || ident.len() > 254 {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "invalid account handle or email",
        ));
    }
    let acc_opt = state.store.get_account_by_handle_or_email(&ident).await?;
    let Some(acc) = acc_opt else {
        verify_dummy_password_blocking(body.password).await;
        state
            .invite_rate_limiter
            .record_failure("auth_login", &client_ip);
        return Err(ApiError::new(
            StatusCode::UNAUTHORIZED,
            "invalid credentials",
        ));
    };
    if acc.auth_kind != "password" || acc.disabled_at.is_some() || acc.password_hash.trim().is_empty()
    {
        verify_dummy_password_blocking(body.password).await;
        state
            .invite_rate_limiter
            .record_failure("auth_login", &client_ip);
        return Err(ApiError::new(
            StatusCode::UNAUTHORIZED,
            "invalid credentials",
        ));
    }
    if !verify_password_blocking(body.password, acc.password_hash.clone()).await {
        state
            .invite_rate_limiter
            .record_failure("auth_login", &client_ip);
        return Err(ApiError::new(
            StatusCode::UNAUTHORIZED,
            "invalid credentials",
        ));
    }
    state.invite_rate_limiter.clear("auth_login", &client_ip);

    let resp = issue_session_response(state.store.as_ref(), acc).await?;
    Ok(Json(resp))
}

async fn oauth_start(
    State(state): State<AppState>,
    ClientIp(client_ip): ClientIp,
    Path(provider_raw): Path<String>,
    body: Option<Json<OAuthStartRequest>>,
) -> Result<Json<OAuthStartResponse>, ApiError> {
    state
        .invite_rate_limiter
        .check_limit("auth_oauth_start", &client_ip, 60)?;
    state
        .invite_rate_limiter
        .record_failure("auth_oauth_start", &client_ip);
    let _ = body;
    let provider = OAuthProvider::parse(&provider_raw).map_err(|e| match e {
        OAuthError::UnsupportedProvider(p) => {
            ApiError::new(StatusCode::BAD_REQUEST, format!("不支持的登录方式：{p}"))
        }
        other => ApiError::new(StatusCode::BAD_REQUEST, other.to_string()),
    })?;
    let started = state.oauth.start_flow(provider).map_err(|e| match e {
        OAuthError::NotConfigured(p) => ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            format!("当前 Hub 尚未配置 {p} OAuth 登录"),
        ),
        OAuthError::TooManyFlows => ApiError::new(
            StatusCode::TOO_MANY_REQUESTS,
            "当前登录请求较多，请稍后再试",
        ),
        other => ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, other.to_string()),
    })?;
    Ok(Json(started))
}

#[derive(Debug, serde::Deserialize)]
struct OAuthCallbackQuery {
    #[serde(default)]
    state: Option<String>,
    #[serde(default)]
    code: Option<String>,
    #[serde(default)]
    error: Option<String>,
    #[serde(default)]
    error_description: Option<String>,
}

async fn oauth_callback(
    State(state): State<AppState>,
    Path(provider_raw): Path<String>,
    Query(query): Query<OAuthCallbackQuery>,
) -> (StatusCode, Html<String>) {
    let Ok(provider) = OAuthProvider::parse(&provider_raw) else {
        return (
            StatusCode::BAD_REQUEST,
            Html(render_oauth_callback_html(
                false,
                "登录方式不受支持",
                "请关闭此页面并返回 Astmora 客户端重试。",
            )),
        );
    };
    let Some(oauth_state) = query
        .state
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return (
            StatusCode::BAD_REQUEST,
            Html(render_oauth_callback_html(
                false,
                "缺少授权状态参数",
                "此次登录请求已失效，请返回 Astmora 客户端重新发起登录。",
            )),
        );
    };

    let (poll_id, code_verifier) = match state.oauth.take_state_for_callback(provider, oauth_state) {
        Ok(pair) => pair,
        Err(_) => {
            return (
                StatusCode::BAD_REQUEST,
                Html(render_oauth_callback_html(
                    false,
                    "登录会话已过期",
                    "授权链接已过期或已被使用，请返回 Astmora 客户端重新发起登录。",
                )),
            );
        }
    };

    if let Some(err) = query
        .error
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let desc = query
            .error_description
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(err);
        state
            .oauth
            .fail_flow(&poll_id, format!("授权被取消或拒绝：{desc}"));
        return (
            StatusCode::OK,
            Html(render_oauth_callback_html(
                false,
                "授权未完成",
                &format!("第三方授权返回错误：{desc}。你可以关闭此页面。"),
            )),
        );
    }

    let Some(code) = query
        .code
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        state.oauth.fail_flow(&poll_id, "第三方未返回授权码".into());
        return (
            StatusCode::BAD_REQUEST,
            Html(render_oauth_callback_html(
                false,
                "缺少授权码",
                "请返回 Astmora 客户端重新发起登录。",
            )),
        );
    };

    let profile = match state
        .oauth
        .exchange_code_for_profile(provider, code, &code_verifier)
        .await
    {
        Ok(p) => p,
        Err(err) => {
            tracing::warn!(provider = provider.as_str(), error = %err, "oauth callback exchange failed");
            state.oauth.fail_flow(&poll_id, format!("获取第三方用户信息失败：{err}"));
            return (
                StatusCode::BAD_GATEWAY,
                Html(render_oauth_callback_html(
                    false,
                    "登录失败",
                    "无法从第三方平台验证身份，请返回 Astmora 客户端重试。",
                )),
            );
        }
    };

    let acc = match state
        .store
        .find_or_create_oauth_account(OAuthUpsertAccountInput {
            provider: profile.provider.as_str().to_owned(),
            provider_user_id: profile.provider_user_id,
            email: profile.email,
            email_verified: profile.email_verified,
            preferred_handle: profile.preferred_handle,
            display_name: profile.display_name,
            avatar_url: profile.avatar_url,
            allow_register: state.allow_register,
        })
        .await
    {
        Ok(a) => a,
        Err(err) => {
            let msg = err.to_string();
            state.oauth.fail_flow(&poll_id, msg.clone());
            return (
                StatusCode::FORBIDDEN,
                Html(render_oauth_callback_html(
                    false,
                    "账号登录受限",
                    &msg,
                )),
            );
        }
    };

    match issue_session_response(state.store.as_ref(), acc.clone()).await {
        Ok(auth_resp) => {
            state.oauth.complete_flow(&poll_id, auth_resp);
            (
                StatusCode::OK,
                Html(render_oauth_callback_html(
                    true,
                    "登录成功",
                    &format!(
                        "已登录账号 @{}，你可以关闭此页面并返回 Astmora 客户端。",
                        acc.handle
                    ),
                )),
            )
        }
        Err(err) => {
            state.oauth.fail_flow(&poll_id, err.message.clone());
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                Html(render_oauth_callback_html(
                    false,
                    "会话签发失败",
                    "请返回 Astmora 客户端重试。",
                )),
            )
        }
    }
}

async fn oauth_poll(
    State(state): State<AppState>,
    Json(body): Json<OAuthPollRequest>,
) -> Json<OAuthPollResponse> {
    Json(
        state
            .oauth
            .poll_flow(body.poll_id.trim(), body.poll_secret.trim()),
    )
}

async fn logout_account(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    if let Some(tok) = extract_bearer_token(&headers) {
        state.store.delete_session(&sha256_hex(&tok)).await?;
    }
    Ok(Json(json!({ "ok": true })))
}

#[derive(Debug, serde::Deserialize)]
struct ResetPasswordRequest {
    email: String,
    code: String,
    new_password: String,
}

async fn reset_password_with_email_code(
    State(state): State<AppState>,
    ClientIp(client_ip): ClientIp,
    Json(body): Json<ResetPasswordRequest>,
) -> Result<Json<Value>, ApiError> {
    state
        .invite_rate_limiter
        .check_limit("auth_password_reset", &client_ip, 15)?;
    let email = normalize_email(&body.email)?;
    let code = normalize_email_code(&body.code)?;
    if body.new_password.len() < 6 {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "password must be at least 6 characters",
        ));
    }
    if body.new_password.len() > MAX_PASSWORD_BYTES {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            format!("password must be at most {MAX_PASSWORD_BYTES} bytes"),
        ));
    }
    let code_hash = hash_email_code(&email, &code);
    let verified = state
        .store
        .verify_and_consume_email_code(
            &email,
            None,
            &code_hash,
            Utc::now(),
            EMAIL_CODE_MAX_ATTEMPTS,
        )
        .await?;
    if !verified {
        state
            .invite_rate_limiter
            .record_failure("auth_password_reset", &client_ip);
        return Err(ApiError::new(
            StatusCode::UNAUTHORIZED,
            "邮箱验证码无效或已过期，请重新获取",
        ));
    }
    let acc = state
        .store
        .get_account_by_handle_or_email(&email)
        .await?
        .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "未找到该邮箱对应的账号"))?;
    let pw_hash = hash_password_blocking(body.new_password).await?;
    state
        .store
        .update_account_password_and_revoke_sessions(&acc.id, &pw_hash)
        .await?;
    state
        .invite_rate_limiter
        .clear("auth_password_reset", &client_ip);
    let _ = state
        .store
        .write_audit_log(None, "account.password_reset", &acc.id, json!({ "email": email }))
        .await;
    Ok(Json(json!({ "ok": true })))
}

async fn export_my_account_data(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let acc = authenticate_session(state.store.as_ref(), &headers).await?;
    let exported = state.store.export_account_data(&acc.id).await?;
    let body = serde_json::to_string_pretty(&exported).unwrap_or_else(|_| "{}".into());
    Ok((
        StatusCode::OK,
        [
            (
                axum::http::header::CONTENT_TYPE,
                "application/json; charset=utf-8",
            ),
            (
                axum::http::header::CONTENT_DISPOSITION,
                "attachment; filename=\"astmora-account-export.json\"",
            ),
        ],
        body,
    )
        .into_response())
}

#[derive(Debug, Default, serde::Deserialize)]
struct DeleteAccountRequest {
    #[serde(default)]
    password: Option<String>,
    #[serde(default)]
    confirm_handle: Option<String>,
}

async fn delete_my_account(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Option<Json<DeleteAccountRequest>>,
) -> Result<Json<Value>, ApiError> {
    let acc = authenticate_session(state.store.as_ref(), &headers).await?;
    let req = body.map(|Json(b)| b).unwrap_or_default();

    // Require re-verification before irreversible erasure: password for password accounts,
    // or explicit handle confirmation for OAuth/email-code accounts.
    if !acc.password_hash.trim().is_empty() {
        let supplied = req.password.unwrap_or_default();
        if supplied.is_empty() || !verify_password_blocking(supplied, acc.password_hash.clone()).await
        {
            return Err(ApiError::new(
                StatusCode::UNAUTHORIZED,
                "注销账号需要验证当前密码",
            ));
        }
    } else {
        let confirm = req.confirm_handle.as_deref().unwrap_or("").trim();
        if confirm.is_empty() || !confirm.eq_ignore_ascii_case(&acc.handle) {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                "注销无密码账号必须提供 confirm_handle 并与当前用户名一致",
            ));
        }
    }

    let revoked_nodes = state.store.delete_account_self(&acc.id).await?;
    for nid in &revoked_nodes {
        state.bell_hub.broadcast_revocation(nid);
        state.bell_hub.disconnect_node(nid);
    }
    let _ = state
        .store
        .write_audit_log(
            None,
            "account.self_delete",
            &acc.id,
            json!({ "revoked_nodes": revoked_nodes.len() }),
        )
        .await;
    Ok(Json(json!({
        "ok": true,
        "deleted_account_id": acc.id,
        "revoked_devices": revoked_nodes.len(),
    })))
}

pub(crate) fn path_and_query_from_req(req: &Request) -> String {
    req.uri()
        .path_and_query()
        .map(|pq| pq.as_str().to_owned())
        .unwrap_or_else(|| req.uri().path().to_owned())
}

pub(crate) fn parse_json<T: DeserializeOwned>(bytes: &[u8]) -> Result<T, ApiError> {
    serde_json::from_slice(bytes)
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, format!("invalid json body: {e}")))
}

fn sanitize_machine_id(raw: Option<String>) -> Option<String> {
    let s = raw?;
    let trimmed = s.trim();
    if trimmed.is_empty()
        || trimmed.len() > 80
        || !trimmed
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
    {
        return None;
    }
    Some(trimmed.to_owned())
}

pub(crate) fn device_to_view(d: DeviceRecord) -> DeviceView {
    DeviceView {
        node_id: d.node_id,
        account_id: d.account_id,
        account_handle: None,
        account_auth_kind: None,
        name: d.name,
        mesh_ip: d.mesh_ip,
        mesh_domain: d.mesh_domain,
        legacy_device_id: d.legacy_device_id,
        machine_id: d.machine_id,
        os: d.os,
        arch: d.arch,
        app_version: d.app_version,
        capabilities: d.capabilities,
        revoked_at: d.revoked_at.map(|t| t.to_rfc3339()),
        created_at: d.created_at.to_rfc3339(),
        last_seen_at: d.last_seen_at.to_rfc3339(),
    }
}

pub(crate) async fn device_to_view_with_account(
    store: &dyn HubStore,
    d: DeviceRecord,
) -> DeviceView {
    let account = store.get_account_by_id(&d.account_id).await.ok().flatten();
    let mut view = device_to_view(d);
    if let Some(acc) = account {
        view.account_handle = Some(acc.handle);
        view.account_auth_kind = Some(acc.auth_kind);
    }
    view
}

fn grant_to_view(g: PeerGrantRecord) -> PeerGrantView {
    PeerGrantView {
        id: g.id,
        owner_node_id: g.owner_node_id,
        owner_account_id: g.owner_account_id,
        peer_node_id: g.peer_node_id,
        peer_account_id: g.peer_account_id,
        scopes: g.scopes,
        mode: g.mode,
        created_at: g.created_at.to_rfc3339(),
        revoked_at: g.revoked_at.map(|t| t.to_rfc3339()),
    }
}

/// Dual-authenticated: Account Session Bearer + Ed25519 signature proving key ownership.
async fn register_device(State(state): State<AppState>, req: Request) -> Result<Json<DeviceView>, ApiError> {
    let method = req.method().as_str().to_owned();
    let pq = path_and_query_from_req(&req);
    let headers = req.headers().clone();
    let bytes = axum::body::to_bytes(req.into_body(), 128 * 1024)
        .await
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, format!("read body failed: {e}")))?;

    let account = authenticate_session(state.store.as_ref(), &headers).await?;
    let node_id = verify_unregistered_device_signature(
        &state.replay_cache,
        &method,
        &pq,
        &headers,
        &bytes,
    )?;
    let body: RegisterDeviceRequest = parse_json(&bytes)?;
    let clean_name = body.name.trim();
    if clean_name.is_empty() {
        return Err(ApiError::new(StatusCode::BAD_REQUEST, "device name is empty"));
    }

    // Only enforce device quota when adding a *new* active device to this account;
    // re-registering an existing active device owned by this account always succeeds.
    let node_id_str = node_id.to_string();
    let already_active_same_account = matches!(
        state.store.get_device(&node_id_str).await?,
        Some(existing) if existing.account_id == account.id && existing.revoked_at.is_none()
    );
    if !already_active_same_account {
        billing_http::enforce_account_quota(
            &state,
            &account.id,
            billing_http::QuotaKind::Devices,
        )
        .await?;
    }

    let device = state
        .store
        .upsert_device(UpsertDeviceInput {
            node_id: node_id_str,
            account_id: account.id.clone(),
            name: clean_name.chars().take(64).collect(),
            legacy_device_id: body.legacy_device_id,
            machine_id: sanitize_machine_id(body.machine_id),
            os: body.os,
            arch: body.arch,
            app_version: body.app_version,
            capabilities: body.capabilities,
        })
        .await?;

    // Notify same-account peers so they immediately pick up the newly bound device.
    if let Ok(account_nodes) = state.store.list_account_nodes(&account.id, Utc::now()).await {
        let targets: Vec<String> = account_nodes
            .into_iter()
            .map(|n| n.device.node_id)
            .collect();
        mesh_groups_http::notify_mesh_group_changed(&state, "", "account_device_joined", &targets);
    }
    notify_account_mesh_all_member_joined(&state, &device.node_id).await;

    let mut view = device_to_view(device);
    view.account_handle = Some(account.handle);
    view.account_auth_kind = Some(account.auth_kind);
    Ok(Json(view))
}

async fn notify_account_mesh_all_member_joined(state: &AppState, joined_node_id: &str) {
    let Ok(groups) = state.store.list_groups(joined_node_id, false).await else {
        return;
    };
    for grp in groups.into_iter().filter(|g| g.is_account_mesh_all) {
        if let Ok(members) = state.store.list_active_group_member_ids(&grp.id).await {
            for member_id in members {
                if member_id == joined_node_id {
                    continue;
                }
                state.bell_hub.notify_node(
                    &member_id,
                    astmora_mesh::proto::HubBellEvent::GroupActivity {
                        group_id: grp.id.clone(),
                        seq: grp.latest_seq,
                        kind: "member.joined".to_owned(),
                    },
                );
            }
        }
    }
}

/// Device enrollment / Ed25519 reconnect:
/// - Already-bound password-account devices can always refresh metadata & reconnect with their
///   Ed25519 key (even after a 30-day login session expires or when anonymous enrollment is off).
/// - Brand-new accountless enrollment (e.g. headless `astmora-node --join-code`) requires
///   `allow_anonymous_enroll` (+ optional Hub access key).
async fn enroll_device(State(state): State<AppState>, req: Request) -> Result<Json<DeviceView>, ApiError> {
    let client_ip = client_ip_from_parts(req.extensions(), req.headers());
    state
        .invite_rate_limiter
        .check_limit("device_enroll", &client_ip, 60)?;
    state
        .invite_rate_limiter
        .record_failure("device_enroll", &client_ip);
    let method = req.method().as_str().to_owned();
    let pq = path_and_query_from_req(&req);
    let headers = req.headers().clone();

    let bytes = axum::body::to_bytes(req.into_body(), 128 * 1024)
        .await
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, format!("read body failed: {e}")))?;

    let node_id = verify_unregistered_device_signature(
        &state.replay_cache,
        &method,
        &pq,
        &headers,
        &bytes,
    )?;

    let is_existing_password_device = if let Some(existing) =
        state.store.get_device(&node_id.to_string()).await?
    {
        if existing.revoked_at.is_some() {
            return Err(ApiError::new(
                StatusCode::FORBIDDEN,
                "device has been revoked; generate a new device key",
            ));
        }
        match state.store.get_account_by_id(&existing.account_id).await? {
            Some(acc) if acc.auth_kind == "password" => {
                if acc.disabled_at.is_some() {
                    return Err(ApiError::new(
                        StatusCode::FORBIDDEN,
                        "account is disabled",
                    ));
                }
                true
            }
            _ => false,
        }
    } else {
        false
    };

    if !is_existing_password_device {
        if !state.allow_anonymous_enroll {
            return Err(ApiError::new(
                StatusCode::FORBIDDEN,
                "anonymous device enrollment is disabled on this hub",
            ));
        }
        if let Some(ref expected_key) = state.access_key {
            let provided = headers
                .get(HEADER_HUB_KEY)
                .and_then(|v| v.to_str().ok())
                .map(str::trim)
                .unwrap_or("");
            if provided.is_empty() || !constant_time_eq_secret(provided, expected_key) {
                return Err(ApiError::new(
                    StatusCode::UNAUTHORIZED,
                    "missing or invalid X-Astmora-Hub-Key",
                ));
            }
        }
    }

    let body: RegisterDeviceRequest = parse_json(&bytes)?;
    let clean_name = body.name.trim();
    if clean_name.is_empty() {
        return Err(ApiError::new(StatusCode::BAD_REQUEST, "device name is empty"));
    }

    let device = state
        .store
        .enroll_anonymous_device(EnrollDeviceInput {
            node_id: node_id.to_string(),
            name: clean_name.chars().take(64).collect(),
            legacy_device_id: body.legacy_device_id,
            machine_id: sanitize_machine_id(body.machine_id),
            os: body.os,
            arch: body.arch,
            app_version: body.app_version,
            capabilities: body.capabilities,
        })
        .await?;

    notify_account_mesh_all_member_joined(&state, &device.node_id).await;

    Ok(Json(
        device_to_view_with_account(state.store.as_ref(), device).await,
    ))
}

async fn list_nodes(State(state): State<AppState>, req: Request) -> Result<Json<NodeListResponse>, ApiError> {
    let method = req.method().as_str().to_owned();
    let pq = path_and_query_from_req(&req);
    let headers = req.headers().clone();
    let now = Utc::now();

    let (account_id, requester_node_id) = if headers.contains_key(astmora_mesh::proto::HEADER_NODE_ID) {
        let dev = authenticate_device_signature(
            state.store.as_ref(),
            &state.replay_cache,
            &method,
            &pq,
            &headers,
            &[],
        )
        .await?;
        (dev.account_id, Some(dev.node_id))
    } else {
        let acc = authenticate_session(state.store.as_ref(), &headers).await?;
        (acc.id, None)
    };

    let own = state.store.list_account_nodes(&account_id, now).await?;
    let mut by_id: HashMap<String, NodeSummary> = HashMap::new();
    for item in own {
        by_id.insert(
            item.device.node_id.clone(),
            NodeSummary {
                node_id: item.device.node_id,
                account_id: item.device.account_id,
                account_handle: None,
                account_display_name: None,
                account_avatar_url: None,
                name: item.device.name,
                mesh_ip: item.device.mesh_ip,
                mesh_domain: item.device.mesh_domain,
                direct_addrs: item.direct_addrs,
                relay_url: item.relay_url,
                os: item.device.os,
                arch: item.device.arch,
                online: item.online,
                last_seen_at: item.device.last_seen_at.to_rfc3339(),
                capabilities: item.device.capabilities,
                relation: PeerRelation::SelfAccount,
                scopes: vec![
                    SCOPE_WORKBENCH.into(),
                    SCOPE_XFER.into(),
                    SCOPE_GROUP.into(),
                    SCOPE_CONTROL.into(),
                ],
                mesh_group_ids: Vec::new(),
            },
        );
    }

    if let Some(ref self_node_id) = requester_node_id {
        // Multi-group Device Mesh peers: full zero-auth mutual control + workbench switching.
        // Intentionally NEVER queries `control_invites` / `control_sessions` (zero mesh discovery).
        let mesh_group_peers = state
            .store
            .list_mesh_group_peer_nodes(self_node_id, now)
            .await?;
        for (item, group_ids) in mesh_group_peers {
            if let Some(existing) = by_id.get_mut(&item.device.node_id) {
                existing.mesh_group_ids = group_ids;
                continue;
            }
            by_id.insert(
                item.device.node_id.clone(),
                NodeSummary {
                    node_id: item.device.node_id,
                    account_id: item.device.account_id,
                    account_handle: None,
                    account_display_name: None,
                    account_avatar_url: None,
                    name: item.device.name,
                    mesh_ip: item.device.mesh_ip,
                    mesh_domain: item.device.mesh_domain,
                    direct_addrs: item.direct_addrs,
                    relay_url: item.relay_url,
                    os: item.device.os,
                    arch: item.device.arch,
                    online: item.online,
                    last_seen_at: item.device.last_seen_at.to_rfc3339(),
                    capabilities: item.device.capabilities,
                    relation: PeerRelation::MeshGroup,
                    scopes: vec![
                        SCOPE_WORKBENCH.into(),
                        SCOPE_XFER.into(),
                        SCOPE_GROUP.into(),
                        SCOPE_CONTROL.into(),
                    ],
                    mesh_group_ids: group_ids,
                },
            );
        }

        let grants = state.store.list_grants_for_node(self_node_id).await?;
        for grant in grants {
            let peer_id = if grant.owner_node_id == *self_node_id {
                grant.peer_node_id
            } else {
                grant.owner_node_id
            };
            if by_id.contains_key(&peer_id) {
                continue;
            }
            let Some(peer_dev) = state.store.get_device(&peer_id).await? else {
                continue;
            };
            if peer_dev.revoked_at.is_some() {
                continue;
            }
            let ep = state.store.get_device_endpoint(&peer_id, now).await?;
            let online = ep.is_some();
            let direct_addrs = ep.as_ref().map(|e| e.direct_addrs.clone()).unwrap_or_default();
            let relay_url = ep
                .as_ref()
                .map(|e| e.relay_url.trim().to_owned())
                .filter(|s| !s.is_empty());
            by_id.insert(
                peer_id.clone(),
                NodeSummary {
                    node_id: peer_dev.node_id,
                    account_id: peer_dev.account_id,
                    account_handle: None,
                    account_display_name: None,
                    account_avatar_url: None,
                    name: peer_dev.name,
                    mesh_ip: peer_dev.mesh_ip,
                    mesh_domain: peer_dev.mesh_domain,
                    direct_addrs,
                    relay_url,
                    os: peer_dev.os,
                    arch: peer_dev.arch,
                    online,
                    last_seen_at: peer_dev.last_seen_at.to_rfc3339(),
                    capabilities: peer_dev.capabilities,
                    relation: PeerRelation::PeerGrant,
                    scopes: grant.scopes,
                    mesh_group_ids: Vec::new(),
                },
            );
        }

        let group_peers = state.store.list_group_peer_nodes(self_node_id, now).await?;
        for item in group_peers {
            if by_id.contains_key(&item.device.node_id) {
                continue;
            }
            by_id.insert(
                item.device.node_id.clone(),
                NodeSummary {
                    node_id: item.device.node_id,
                    account_id: item.device.account_id,
                    account_handle: None,
                    account_display_name: None,
                    account_avatar_url: None,
                    name: item.device.name,
                    // Privacy invariant: unrelated chat-group peers do NOT receive virtual/LAN/WAN IPs.
                    mesh_ip: None,
                    mesh_domain: None,
                    direct_addrs: Vec::new(),
                    relay_url: None,
                    os: item.device.os,
                    arch: item.device.arch,
                    online: item.online,
                    last_seen_at: item.device.last_seen_at.to_rfc3339(),
                    capabilities: item.device.capabilities,
                    relation: PeerRelation::GroupPeer,
                    // Security invariant: group peers only get xfer & group, NEVER workbench!
                    scopes: vec![SCOPE_XFER.into(), SCOPE_GROUP.into()],
                    mesh_group_ids: Vec::new(),
                },
            );
        }
    }

    let mut nodes: Vec<NodeSummary> = by_id.into_values().collect();
    let mut acct_cache: HashMap<String, Option<crate::store::AccountRecord>> = HashMap::new();
    for node in &mut nodes {
        if node.account_id.is_empty() {
            continue;
        }
        if !acct_cache.contains_key(&node.account_id) {
            let rec = state
                .store
                .get_account_by_id(&node.account_id)
                .await
                .ok()
                .flatten();
            acct_cache.insert(node.account_id.clone(), rec);
        }
        if let Some(Some(acct)) = acct_cache.get(&node.account_id) {
            node.account_handle = Some(acct.handle.clone());
            node.account_display_name = acct.display_name.clone();
            node.account_avatar_url = acct.avatar_url.clone();
        }
    }
    nodes.sort_by(|a, b| a.name.cmp(&b.name).then_with(|| a.node_id.cmp(&b.node_id)));
    Ok(Json(NodeListResponse { nodes }))
}

async fn publish_self_addr(
    State(state): State<AppState>,
    req: Request,
) -> Result<Json<NodeAddrResponse>, ApiError> {
    let method = req.method().as_str().to_owned();
    let pq = path_and_query_from_req(&req);
    let headers = req.headers().clone();
    let bytes = axum::body::to_bytes(req.into_body(), 128 * 1024)
        .await
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, format!("read body failed: {e}")))?;

    let dev = authenticate_device_signature(
        state.store.as_ref(),
        &state.replay_cache,
        &method,
        &pq,
        &headers,
        &bytes,
    )
    .await?;
    let body: UpdateEndpointAddrRequest = parse_json(&bytes)?;
    if body.direct_addrs.len() > MAX_DIRECT_ADDRS {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            format!("direct_addrs exceeds maximum of {MAX_DIRECT_ADDRS} addresses"),
        ));
    }
    let relay_url = if body.relay_url.trim().is_empty() {
        state.relay_url.clone()
    } else {
        let trimmed = body.relay_url.trim();
        if trimmed.len() > MAX_RELAY_URL_LEN {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                format!("relay_url exceeds {MAX_RELAY_URL_LEN} characters"),
            ));
        }
        trimmed.to_owned()
    };
    let expires_at = Utc::now() + Duration::seconds(state.addr_ttl_secs.max(30));

    let ep = state
        .store
        .upsert_device_endpoint(
            &dev.node_id,
            &relay_url,
            &body.direct_addrs,
            body.capabilities.as_ref(),
            expires_at,
        )
        .await?;

    Ok(Json(NodeAddrResponse {
        node_id: ep.node_id,
        relay_url: ep.relay_url,
        direct_addrs: ep.direct_addrs,
        updated_at: ep.updated_at.to_rfc3339(),
        expires_at: ep.expires_at.to_rfc3339(),
    }))
}

async fn resolve_node_addr(
    State(state): State<AppState>,
    Path(target_node_id): Path<String>,
    req: Request,
) -> Result<Json<NodeAddrResponse>, ApiError> {
    let method = req.method().as_str().to_owned();
    let pq = path_and_query_from_req(&req);
    let headers = req.headers().clone();

    let requester = authenticate_device_signature(
        state.store.as_ref(),
        &state.replay_cache,
        &method,
        &pq,
        &headers,
        &[],
    )
    .await?;

    let target = state
        .store
        .get_device(&target_node_id)
        .await?
        .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "target node not found"))?;
    if target.revoked_at.is_some()
        || state.store.is_account_disabled(&target.account_id).await?
    {
        return Err(ApiError::new(StatusCode::FORBIDDEN, "target device revoked"));
    }

    let same_account = requester.account_id == target.account_id;
    let is_trusted_peer = if same_account {
        true
    } else if state
        .store
        .shares_active_mesh_group(&requester.node_id, &target.node_id)
        .await?
    {
        true
    } else {
        state
            .store
            .has_active_grant(&requester.node_id, &target.node_id)
            .await?
    };
    let is_group_only = if is_trusted_peer {
        false
    } else {
        state
            .store
            .shares_active_group(&requester.node_id, &target.node_id)
            .await?
    };
    let is_hubnet_reachable = if is_trusted_peer || is_group_only {
        false
    } else {
        let hubnet = state
            .store
            .get_hubnet_config(&state.default_hubnet)
            .await
            .unwrap_or_else(|_| state.default_hubnet.clone());
        hubnet.enabled
            && astmora_mesh::proto::capabilities_hubnet_allow_inbound(&target.capabilities)
    };
    if !is_trusted_peer && !is_group_only && !is_hubnet_reachable {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "not authorized to resolve target node address",
        ));
    }

    let ep = state
        .store
        .get_device_endpoint(&target.node_id, Utc::now())
        .await?
        .ok_or_else(|| {
            ApiError::new(StatusCode::NOT_FOUND, "target node address unavailable or expired")
        })?;

    Ok(Json(NodeAddrResponse {
        node_id: ep.node_id,
        relay_url: ep.relay_url,
        // Privacy invariant: chat-group-only peers route over Relay and never receive LAN/WAN IPs.
        direct_addrs: if is_group_only {
            Vec::new()
        } else {
            ep.direct_addrs
        },
        updated_at: ep.updated_at.to_rfc3339(),
        expires_at: ep.expires_at.to_rfc3339(),
    }))
}

async fn authenticate_account_or_device(
    state: &AppState,
    method: &str,
    pq: &str,
    headers: &HeaderMap,
    bytes: &[u8],
) -> Result<(String, Option<String>), ApiError> {
    if headers.contains_key(astmora_mesh::proto::HEADER_NODE_ID) {
        let dev = authenticate_device_signature(
            state.store.as_ref(),
            &state.replay_cache,
            method,
            pq,
            headers,
            bytes,
        )
        .await?;
        Ok((dev.account_id, Some(dev.node_id)))
    } else {
        let acc = authenticate_session(state.store.as_ref(), headers).await?;
        Ok((acc.id, None))
    }
}

async fn patch_device(
    State(state): State<AppState>,
    Path(target_node_id): Path<String>,
    req: Request,
) -> Result<Json<DeviceView>, ApiError> {
    let method = req.method().as_str().to_owned();
    let pq = path_and_query_from_req(&req);
    let headers = req.headers().clone();
    let bytes = axum::body::to_bytes(req.into_body(), 64 * 1024)
        .await
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, format!("read body failed: {e}")))?;

    let (actor_account_id, actor_node_id) =
        authenticate_account_or_device(&state, &method, &pq, &headers, &bytes).await?;
    let target = state
        .store
        .get_device(&target_node_id)
        .await?
        .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "device not found"))?;
    if target.account_id != actor_account_id {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "cannot modify device owned by another account",
        ));
    }

    let body: PatchDeviceRequest = parse_json(&bytes)?;
    let validated_name = match body.name {
        Some(raw) => {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                return Err(ApiError::new(StatusCode::BAD_REQUEST, "device name is empty"));
            }
            if trimmed.chars().count() > 64 {
                return Err(ApiError::new(
                    StatusCode::BAD_REQUEST,
                    "device name exceeds 64 characters",
                ));
            }
            if trimmed.chars().any(char::is_control) {
                return Err(ApiError::new(
                    StatusCode::BAD_REQUEST,
                    "device name contains control characters",
                ));
            }
            Some(trimmed.to_owned())
        }
        None => None,
    };
    let prev_name = target.name.clone();
    let updated = state
        .store
        .update_device_metadata(&target_node_id, validated_name, body.capabilities)
        .await?;
    if updated.name != prev_name {
        let _ = state
            .store
            .write_audit_log(
                actor_node_id.as_deref(),
                "device.rename",
                &updated.node_id,
                json!({
                    "from": prev_name,
                    "to": updated.name,
                }),
            )
            .await;
        notify_account_and_mesh_peers(
            &state,
            &actor_account_id,
            &[updated.node_id.clone()],
            "device_renamed",
        )
        .await;
    }
    Ok(Json(device_to_view(updated)))
}

async fn revoke_device(
    State(state): State<AppState>,
    Path(target_node_id): Path<String>,
    req: Request,
) -> Result<Json<RevokeDeviceResponse>, ApiError> {
    let method = req.method().as_str().to_owned();
    let pq = path_and_query_from_req(&req);
    let headers = req.headers().clone();

    let (actor_account_id, actor_node_id) =
        authenticate_account_or_device(&state, &method, &pq, &headers, &[]).await?;
    let target = state
        .store
        .get_device(&target_node_id)
        .await?
        .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "device not found"))?;
    if target.account_id != actor_account_id {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "cannot revoke device owned by another account",
        ));
    }

    let revoked_at = state
        .store
        .revoke_device(&target_node_id, actor_node_id.as_deref())
        .await?;
    state.bell_hub.broadcast_revocation(&target_node_id);

    Ok(Json(RevokeDeviceResponse {
        node_id: target_node_id,
        revoked_at: revoked_at.to_rfc3339(),
    }))
}

async fn set_device_mesh_ip(
    State(state): State<AppState>,
    Path(target_node_id): Path<String>,
    req: Request,
) -> Result<Json<astmora_mesh::proto::SetDeviceMeshIpResponse>, ApiError> {
    let method = req.method().as_str().to_owned();
    let pq = path_and_query_from_req(&req);
    let headers = req.headers().clone();
    let bytes = axum::body::to_bytes(req.into_body(), 64 * 1024)
        .await
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, format!("read body failed: {e}")))?;

    let (actor_account_id, actor_node_id) =
        authenticate_account_or_device(&state, &method, &pq, &headers, &bytes).await?;
    let body: astmora_mesh::proto::SetDeviceMeshIpRequest = parse_json(&bytes)?;

    let (updated, swapped) = state
        .store
        .set_device_mesh_ip(
            &target_node_id,
            &body.mesh_ip,
            body.swap,
            Some(&actor_account_id),
        )
        .await?;

    let _ = state
        .store
        .write_audit_log(
            actor_node_id.as_deref(),
            "device.set_mesh_ip",
            &updated.node_id,
            json!({
                "mesh_ip": updated.mesh_ip,
                "swapped_node_id": swapped.as_ref().map(|d| &d.node_id),
            }),
        )
        .await;

    // Notify both same-account nodes and peers in shared Mesh groups so their TUN IP tables refresh.
    let mut seeds = vec![updated.node_id.clone()];
    if let Some(ref s) = swapped {
        seeds.push(s.node_id.clone());
    }
    notify_account_and_mesh_peers(&state, &actor_account_id, &seeds, "mesh_ip_updated").await;

    Ok(Json(astmora_mesh::proto::SetDeviceMeshIpResponse {
        device: device_to_view(updated),
        swapped_device: swapped.map(device_to_view),
    }))
}

async fn set_device_mesh_domain(
    State(state): State<AppState>,
    Path(target_node_id): Path<String>,
    req: Request,
) -> Result<Json<DeviceView>, ApiError> {
    let method = req.method().as_str().to_owned();
    let pq = path_and_query_from_req(&req);
    let headers = req.headers().clone();
    let bytes = axum::body::to_bytes(req.into_body(), 32 * 1024)
        .await
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, format!("read body failed: {e}")))?;

    let (actor_account_id, actor_node_id) =
        authenticate_account_or_device(&state, &method, &pq, &headers, &bytes).await?;
    let body: astmora_mesh::proto::SetDeviceMeshDomainRequest = parse_json(&bytes)?;

    let hubnet = state
        .store
        .get_hubnet_config(&state.default_hubnet)
        .await
        .unwrap_or_else(|_| state.default_hubnet.clone());
    let claiming = body
        .mesh_domain
        .as_deref()
        .map(str::trim)
        .is_some_and(|s| !s.is_empty());
    if claiming && !hubnet.allow_self_claim_domain {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "当前 Hub 已关闭设备自助申请私网域名，请联系管理员分配",
        ));
    }

    let updated = state
        .store
        .set_device_mesh_domain(
            &target_node_id,
            body.mesh_domain.as_deref(),
            Some(&actor_account_id),
            false,
        )
        .await?;

    let _ = state
        .store
        .write_audit_log(
            actor_node_id.as_deref(),
            "device.set_mesh_domain",
            &updated.node_id,
            json!({ "mesh_domain": updated.mesh_domain }),
        )
        .await;

    notify_account_and_mesh_peers(
        &state,
        &actor_account_id,
        &[updated.node_id.clone()],
        "mesh_domain_updated",
    )
    .await;

    Ok(Json(
        device_to_view_with_account(state.store.as_ref(), updated).await,
    ))
}

#[derive(Debug, Default, serde::Deserialize)]
struct HubNetResolveQuery {
    #[serde(default)]
    domain: Option<String>,
    #[serde(default)]
    ip: Option<String>,
    #[serde(default)]
    node_id: Option<String>,
}

async fn resolve_hubnet_peer(
    State(state): State<AppState>,
    Query(query): Query<HubNetResolveQuery>,
    req: Request,
) -> Result<Json<astmora_mesh::proto::HubNetResolveResponse>, ApiError> {
    let method = req.method().as_str().to_owned();
    let pq = path_and_query_from_req(&req);
    let headers = req.headers().clone();

    let requester = authenticate_device_signature(
        state.store.as_ref(),
        &state.replay_cache,
        &method,
        &pq,
        &headers,
        &[],
    )
    .await?;

    let hubnet = state
        .store
        .get_hubnet_config(&state.default_hubnet)
        .await
        .unwrap_or_else(|_| state.default_hubnet.clone());
    if !hubnet.enabled {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "当前 Hub 未开启全局私网（HubNet）",
        ));
    }

    // Normalize optional domain parameter (strip trailing `.<suffix>` and extract rightmost
    // wildcard device label if caller sent a full FQDN such as `api.las-test.mora`).
    let normalized_domain = query.domain.as_deref().and_then(|raw| {
        let lower = raw.trim().trim_end_matches('.').to_ascii_lowercase();
        if lower.is_empty() {
            return None;
        }
        if let Some(label) =
            astmora_mesh::proto::extract_wildcard_device_label(&lower, &hubnet.domain_suffix)
        {
            return Some(label.to_owned());
        }
        lower.rsplit('.').next().map(str::to_owned)
    });
    let normalized_ip = query.ip.as_deref().and_then(|raw| {
        let trimmed = raw.trim();
        let parsed: std::net::Ipv4Addr = trimmed.parse().ok()?;
        astmora_mesh::proto::is_astmora_mesh_ip(parsed).then(|| parsed.to_string())
    });
    let normalized_node_id = query
        .node_id
        .as_deref()
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty());

    let is_node_id_verify = normalized_domain.is_none()
        && normalized_ip.is_none()
        && normalized_node_id.is_some();

    let Some(found) = state
        .store
        .resolve_hubnet_device(
            normalized_domain.as_deref(),
            normalized_ip.as_deref(),
            normalized_node_id.as_deref(),
            Utc::now(),
        )
        .await?
    else {
        return Err(ApiError::new(
            StatusCode::NOT_FOUND,
            "未找到匹配的全局私网设备",
        ));
    };

    let Some(mesh_ip) = found.device.mesh_ip.clone() else {
        return Err(ApiError::new(
            StatusCode::NOT_FOUND,
            "目标设备尚未分配私网 IP",
        ));
    };

    let is_trusted = requester.account_id == found.device.account_id
        || state
            .store
            .shares_active_mesh_group(&requester.node_id, &found.device.node_id)
            .await?;
    let target_allow_inbound =
        astmora_mesh::proto::capabilities_hubnet_allow_inbound(&found.device.capabilities);

    if !is_trusted && !target_allow_inbound && !is_node_id_verify {
        return Err(ApiError::new(
            StatusCode::NOT_FOUND,
            "未找到匹配的全局私网设备",
        ));
    }

    // For inbound anti-spoofing `node_id` verification against a personal device that does not
    // advertise HubNet inbound, never leak its LAN/WAN direct_addrs or relay_url.
    let expose_endpoints = is_trusted || target_allow_inbound;
    let acct = state
        .store
        .get_account_by_id(&found.device.account_id)
        .await
        .ok()
        .flatten();

    Ok(Json(astmora_mesh::proto::HubNetResolveResponse {
        node_id: found.device.node_id,
        name: found.device.name,
        mesh_ip,
        mesh_domain: found.device.mesh_domain,
        account_id: Some(found.device.account_id),
        account_handle: acct.as_ref().map(|a| a.handle.clone()),
        account_display_name: acct.as_ref().and_then(|a| a.display_name.clone()),
        account_avatar_url: acct.as_ref().and_then(|a| a.avatar_url.clone()),
        online: found.online,
        direct_addrs: if expose_endpoints {
            found.direct_addrs
        } else {
            Vec::new()
        },
        relay_url: if expose_endpoints {
            found.relay_url
        } else {
            None
        },
        hubnet_allow_inbound: target_allow_inbound,
    }))
}

#[derive(Debug, Default, serde::Deserialize)]
struct HubMarketAppsQuery {
    #[serde(default)]
    mine: Option<String>,
}

async fn list_hub_market_apps(
    State(state): State<AppState>,
    Query(query): Query<HubMarketAppsQuery>,
    req: Request,
) -> Result<Json<astmora_mesh::proto::HubMarketAppsResponse>, ApiError> {
    let method = req.method().as_str().to_owned();
    let pq = path_and_query_from_req(&req);
    let headers = req.headers().clone();

    let requester = authenticate_device_signature(
        state.store.as_ref(),
        &state.replay_cache,
        &method,
        &pq,
        &headers,
        &[],
    )
    .await?;

    let hubnet = state
        .store
        .get_hubnet_config(&state.default_hubnet)
        .await
        .unwrap_or_else(|_| state.default_hubnet.clone());
    if !hubnet.enabled {
        return Ok(Json(astmora_mesh::proto::HubMarketAppsResponse {
            apps: Vec::new(),
            hubnet,
        }));
    }

    let include_mine = matches!(
        query.mine.as_deref().map(|s| s.trim().to_ascii_lowercase()).as_deref(),
        Some("1" | "true" | "yes")
    );
    let viewer = include_mine.then_some(requester.account_id.as_str());
    let apps = state
        .store
        .list_hub_market_apps(viewer, false, None, &hubnet.domain_suffix, Utc::now())
        .await?;
    Ok(Json(astmora_mesh::proto::HubMarketAppsResponse {
        apps,
        hubnet,
    }))
}

async fn submit_hub_market_app(
    State(state): State<AppState>,
    req: Request,
) -> Result<(StatusCode, Json<astmora_mesh::proto::HubMarketAppView>), ApiError> {
    let method = req.method().as_str().to_owned();
    let pq = path_and_query_from_req(&req);
    let headers = req.headers().clone();
    let bytes = axum::body::to_bytes(req.into_body(), 64 * 1024)
        .await
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, format!("read body failed: {e}")))?;

    let requester = authenticate_device_signature(
        state.store.as_ref(),
        &state.replay_cache,
        &method,
        &pq,
        &headers,
        &bytes,
    )
    .await?;

    let hubnet = state
        .store
        .get_hubnet_config(&state.default_hubnet)
        .await
        .unwrap_or_else(|_| state.default_hubnet.clone());
    if !hubnet.enabled {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "当前 Hub 未开启全局私网（HubNet），暂不支持提交组网应用市场",
        ));
    }
    if requester
        .mesh_domain
        .as_deref()
        .map(str::trim)
        .unwrap_or("")
        .is_empty()
    {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "提交到 Hub 组网市场前，请先为本机认领一个全局私网域名（如 my-pc.mora）",
        ));
    }

    let payload: astmora_mesh::proto::SubmitHubMarketAppRequest = serde_json::from_slice(&bytes)
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, format!("invalid json: {e}")))?;
    let view = state
        .store
        .submit_hub_market_app(
            &requester.account_id,
            &requester.node_id,
            &payload,
            &hubnet.domain_suffix,
            Utc::now(),
        )
        .await?;
    let _ = state
        .store
        .write_audit_log(
            Some(&requester.node_id),
            "hubnet.market_app.submitted",
            &view.id,
            json!({
                "plugin_id": view.plugin_id,
                "subdomain": view.subdomain,
                "name": view.name,
                "review_status": view.review_status,
            }),
        )
        .await;
    Ok((StatusCode::CREATED, Json(view)))
}

async fn withdraw_hub_market_app(
    State(state): State<AppState>,
    Path(app_id): Path<String>,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    let method = req.method().as_str().to_owned();
    let pq = path_and_query_from_req(&req);
    let headers = req.headers().clone();

    let requester = authenticate_device_signature(
        state.store.as_ref(),
        &state.replay_cache,
        &method,
        &pq,
        &headers,
        &[],
    )
    .await?;

    state
        .store
        .delete_hub_market_app(&app_id, Some(&requester.account_id))
        .await?;
    let _ = state
        .store
        .write_audit_log(
            Some(&requester.node_id),
            "hubnet.market_app.withdrawn",
            &app_id,
            json!({}),
        )
        .await;
    Ok(Json(json!({ "ok": true, "id": app_id })))
}

async fn notify_account_and_mesh_peers(
    state: &AppState,
    account_id: &str,
    seed_nodes: &[String],
    reason: &str,
) {
    let now = Utc::now();
    let mut targets: Vec<String> = seed_nodes.to_vec();
    let mut query_nodes: Vec<String> = seed_nodes.to_vec();
    if let Ok(acct_nodes) = state.store.list_account_nodes(account_id, now).await {
        for item in acct_nodes {
            if !query_nodes.contains(&item.device.node_id) {
                query_nodes.push(item.device.node_id.clone());
            }
            targets.push(item.device.node_id);
        }
    }
    for nid in &query_nodes {
        if let Ok(peers) = state.store.list_mesh_group_peer_nodes(nid, now).await {
            for (peer, _) in peers {
                targets.push(peer.device.node_id);
            }
        }
    }
    mesh_groups_http::notify_mesh_group_changed(state, "", reason, &targets);
}

async fn compact_mesh_ips(
    State(state): State<AppState>,
    req: Request,
) -> Result<Json<astmora_mesh::proto::CompactMeshIpsResponse>, ApiError> {
    let method = req.method().as_str().to_owned();
    let pq = path_and_query_from_req(&req);
    let headers = req.headers().clone();

    let (actor_account_id, actor_node_id) =
        authenticate_account_or_device(&state, &method, &pq, &headers, &[]).await?;
    let changes = state
        .store
        .compact_mesh_ips(Some(&actor_account_id))
        .await?;

    if !changes.is_empty() {
        let _ = state
            .store
            .write_audit_log(
                actor_node_id.as_deref(),
                "device.compact_mesh_ips",
                &actor_account_id,
                json!({ "updated_count": changes.len() }),
            )
            .await;
        let seeds: Vec<String> = changes.iter().map(|c| c.node_id.clone()).collect();
        notify_account_and_mesh_peers(&state, &actor_account_id, &seeds, "mesh_ip_compacted").await;
    }

    Ok(Json(astmora_mesh::proto::CompactMeshIpsResponse {
        updated_count: changes.len(),
        changes,
    }))
}

async fn create_pair_invite(
    State(state): State<AppState>,
    req: Request,
) -> Result<Json<CreatePairInviteResponse>, ApiError> {
    let method = req.method().as_str().to_owned();
    let pq = path_and_query_from_req(&req);
    let headers = req.headers().clone();
    let bytes = axum::body::to_bytes(req.into_body(), 64 * 1024)
        .await
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, format!("read body failed: {e}")))?;

    let issuer = authenticate_device_signature(
        state.store.as_ref(),
        &state.replay_cache,
        &method,
        &pq,
        &headers,
        &bytes,
    )
    .await?;
    let body: CreatePairInviteRequest = if bytes.is_empty() {
        CreatePairInviteRequest::default()
    } else {
        parse_json(&bytes)?
    };

    let mut scopes = if body.scopes.is_empty() {
        if body.mode == PairInviteMode::SameOwner {
            vec![
                SCOPE_WORKBENCH.to_owned(),
                SCOPE_XFER.to_owned(),
                SCOPE_GROUP.to_owned(),
            ]
        } else {
            vec![SCOPE_WORKBENCH.to_owned(), SCOPE_XFER.to_owned()]
        }
    } else {
        body.scopes
    };
    scopes.sort();
    scopes.dedup();
    for s in &scopes {
        if !ALLOWED_SCOPES.contains(&s.as_str()) {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                format!("unsupported scope '{s}'"),
            ));
        }
    }

    let ttl = body.ttl_secs.unwrap_or(300).clamp(30, 3600) as i64;
    let expires_at = Utc::now() + Duration::seconds(ttl);
    let code = generate_random_token("pair_");
    let code_hash = sha256_hex(&code);

    state
        .store
        .create_pair_invite(
            &code_hash,
            &issuer.node_id,
            &issuer.account_id,
            &scopes,
            body.mode,
            expires_at,
        )
        .await?;

    let pair_uri = MeshPairUri {
        hub_url: state.public_hub_url.clone(),
        node_id: issuer.node_id,
        code: code.clone(),
        name: issuer.name,
    }
    .to_uri()
    .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;

    Ok(Json(CreatePairInviteResponse {
        code,
        expires_at: expires_at.to_rfc3339(),
        scopes,
        pair_uri,
        mode: body.mode,
    }))
}

async fn redeem_pair_invite(
    State(state): State<AppState>,
    req: Request,
) -> Result<Json<PeerGrantView>, ApiError> {
    let method = req.method().as_str().to_owned();
    let pq = path_and_query_from_req(&req);
    let headers = req.headers().clone();
    let bytes = axum::body::to_bytes(req.into_body(), 64 * 1024)
        .await
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, format!("read body failed: {e}")))?;

    let redeemer = authenticate_device_signature(
        state.store.as_ref(),
        &state.replay_cache,
        &method,
        &pq,
        &headers,
        &bytes,
    )
    .await?;
    let body: RedeemPairInviteRequest = parse_json(&bytes)?;
    let code = body.code.trim();
    if code.is_empty() {
        return Err(ApiError::new(StatusCode::BAD_REQUEST, "missing pairing code"));
    }
    let grant = state
        .store
        .redeem_pair_invite(&sha256_hex(code), &redeemer.node_id, Utc::now())
        .await?;
    notify_account_mesh_all_member_joined(&state, &redeemer.node_id).await;

    Ok(Json(grant_to_view(grant)))
}

async fn list_grants(
    State(state): State<AppState>,
    req: Request,
) -> Result<Json<PeerGrantsResponse>, ApiError> {
    let method = req.method().as_str().to_owned();
    let pq = path_and_query_from_req(&req);
    let headers = req.headers().clone();
    let dev = authenticate_device_signature(
        state.store.as_ref(),
        &state.replay_cache,
        &method,
        &pq,
        &headers,
        &[],
    )
    .await?;
    let grants = state
        .store
        .list_grants_for_node(&dev.node_id)
        .await?
        .into_iter()
        .map(grant_to_view)
        .collect();
    Ok(Json(PeerGrantsResponse { grants }))
}

async fn revoke_grant(
    State(state): State<AppState>,
    Path(grant_id): Path<String>,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    let method = req.method().as_str().to_owned();
    let pq = path_and_query_from_req(&req);
    let headers = req.headers().clone();
    let dev = authenticate_device_signature(
        state.store.as_ref(),
        &state.replay_cache,
        &method,
        &pq,
        &headers,
        &[],
    )
    .await?;
    state
        .store
        .revoke_grant(&grant_id, &dev.node_id, &dev.account_id)
        .await?;
    Ok(Json(json!({ "ok": true, "revoked": grant_id })))
}

#[cfg(test)]
mod client_ip_tests {
    use super::*;
    use axum::http::HeaderValue;
    use std::net::{IpAddr, Ipv4Addr, SocketAddr};

    #[test]
    fn xff_spoofed_loopback_leftmost_is_rejected_for_rightmost_public_client() {
        let mut ext = axum::http::Extensions::new();
        ext.insert(axum::extract::ConnectInfo(SocketAddr::new(
            IpAddr::V4(Ipv4Addr::LOCALHOST),
            12345,
        )));
        let mut headers = HeaderMap::new();
        headers.insert(
            "x-forwarded-for",
            HeaderValue::from_static("127.0.0.1, 203.0.113.9"),
        );
        assert_eq!(client_ip_from_parts(&ext, &headers), "203.0.113.9");
    }

    #[test]
    fn xff_multi_hop_strips_trusted_proxies_from_right() {
        let trusted = |ip: IpAddr| {
            is_local_or_private_ip(ip) || ip == IpAddr::V4(Ipv4Addr::new(198, 51, 100, 10))
        };
        assert_eq!(
            extract_client_ip_from_xff("1.1.1.1, 203.0.113.42, 198.51.100.10, 127.0.0.1", trusted)
                .as_deref(),
            Some("203.0.113.42")
        );
    }

    #[test]
    fn untrusted_direct_peer_ignores_spoofed_forwarded_headers() {
        let mut ext = axum::http::Extensions::new();
        ext.insert(axum::extract::ConnectInfo(SocketAddr::new(
            IpAddr::V4(Ipv4Addr::new(203, 0, 113, 7)),
            44321,
        )));
        let mut headers = HeaderMap::new();
        headers.insert("x-forwarded-for", HeaderValue::from_static("127.0.0.1"));
        headers.insert("x-real-ip", HeaderValue::from_static("127.0.0.1"));
        assert_eq!(client_ip_from_parts(&ext, &headers), "203.0.113.7");
    }
}
