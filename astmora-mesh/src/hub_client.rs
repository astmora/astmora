use std::sync::{Arc, RwLock};

use base64::{engine::general_purpose::URL_SAFE_NO_PAD as B64_URL, Engine as _};
use chrono::Utc;
use iroh_base::{EndpointId, SecretKey};
use reqwest::{Method, StatusCode};
use serde::{de::DeserializeOwned, Serialize};
use serde_json::Value;
use thiserror::Error;
use url::Url;
use uuid::Uuid;

use crate::proto::{
    sign_http_request, AddGroupAgentRequest, AdminAddMeshGroupMemberRequest,
    AdminCreateMeshGroupRequest, AuthRequest, AuthResponse, BillingCheckoutRequest,
    BillingCheckoutResponse, BillingGatewayDto, BillingPlansResponse, ClaimGroupTaskRequest,
    ControlInviteKind,
    ControlInviteView, ControlInvitesResponse, ControlSessionsResponse, CreateDomainRouteRequest,
    CreateGroupRequest, CreateGroupTaskRequest, CreateMeshGroupInviteRequest,
    CreateMeshGroupRequest, CreatePairInviteRequest, CreatePairInviteResponse, DeviceView,
    DomainRouteListResponse, DomainRouteResolveResponse, DomainRouteView, EmailCodeLoginRequest,
    GroupAgentView, GroupAgentsResponse, GroupCatchupResponse, GroupEventView, GroupFileView,
    GroupFilesResponse, GroupListResponse, GroupMemberView, GroupMembersResponse,
    GroupSummaryView, GroupTaskListResponse, GroupTaskView, GroupView, HubInfoResponse,
    HubMarketAppView, HubMarketAppsResponse, HubNetResolveResponse, HubStorePackageView,
    HubStorePackagesResponse, JoinGroupRequestBody,
    JoinMeshGroupRequest, JoinRequestListResponse, JoinRequestView,
    MeshGroupInviteView, MeshGroupListResponse, MeshGroupMemberView, MeshGroupRole,
    MeshGroupView, NodeAddrResponse, NodeListResponse, OAuthPollRequest, OAuthPollResponse,
    OAuthStartRequest, OAuthStartResponse, PatchDeviceRequest, PeerGrantsResponse,
    PostGroupEventRequest, PostGroupSummaryRequest, PostGroupTypingRequest, PublishRelayRequest,
    RedeemControlInviteRequest, RedeemControlInviteResponse, RedeemPairInviteRequest,
    RefreshControlInviteRequest, RegisterAccountRequest, RegisterDeviceRequest, RelayEndpointView,
    RelayListResponse, RelayPeerAuthorizeResponse, ReviewGroupTaskRequest, ReviewJoinRequestBody,
    RevokeDeviceResponse, SendEmailCodeRequest, SendEmailCodeResponse, SetDeviceMeshDomainRequest,
    SignedEntitlementToken,
    SignedRequestHeaders, SubmitGroupTaskResultRequest, SubmitHubMarketAppRequest,
    UpdateControlInviteRequest,
    UpdateDomainRouteRequest, UpdateEndpointAddrRequest, UpdateGroupAgentRequest,
    UpdateGroupMemberBody, UpdateGroupRequest, UpdateMeshGroupMemberRequest,
    UpdateMeshGroupRequest, UploadGroupFileMeta, UploadHubStorePackageMeta, HEADER_FILE_META,
    HEADER_HUB_KEY, HEADER_NODE_ID, HEADER_NONCE, HEADER_PACKAGE_META, HEADER_SIGNATURE,
    HEADER_TIMESTAMP,
};

#[derive(Debug, Error)]
pub enum HubClientError {
    #[error("invalid hub url: {0}")]
    InvalidUrl(String),
    #[error("http transport error: {0}")]
    Transport(#[from] reqwest::Error),
    #[error("serialization error: {0}")]
    Serialization(#[from] serde_json::Error),
    #[error("hub returned HTTP {status}: {message}")]
    Api { status: StatusCode, message: String },
}

impl HubClientError {
    pub fn is_unauthorized(&self) -> bool {
        matches!(
            self,
            Self::Api {
                status: StatusCode::UNAUTHORIZED,
                ..
            }
        )
    }
}

const MAX_JSON_RESPONSE_BYTES: usize = 16 * 1024 * 1024;
const MAX_FILE_DOWNLOAD_BYTES: usize = 256 * 1024 * 1024;
const FILE_TRANSFER_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(180);

/// Percent-encodes a single URL path segment according to RFC 3986 unreserved characters
/// (`[A-Za-z0-9._~-]`), additionally escaping `.` and `..` so interpolated IDs can never
/// perform path traversal or query/fragment injection.
fn encode_path_segment(s: &str) -> String {
    if s == "." {
        return "%2E".to_owned();
    }
    if s == ".." {
        return "%2E%2E".to_owned();
    }
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~') {
            out.push(b as char);
        } else {
            out.push('%');
            out.push(HEX[(b >> 4) as usize] as char);
            out.push(HEX[(b & 0x0f) as usize] as char);
        }
    }
    out
}

#[derive(Clone)]
pub struct HubClient {
    http: reqwest::Client,
    hub_url: Url,
    secret_key: SecretKey,
    session_token: Arc<RwLock<Option<String>>>,
    access_key: Arc<RwLock<Option<String>>>,
}

impl std::fmt::Debug for HubClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let has_session = self
            .session_token
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .is_some();
        let has_access_key = self
            .access_key
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .is_some();
        f.debug_struct("HubClient")
            .field("hub_url", &self.hub_url)
            .field("node_id", &self.secret_key.public())
            .field(
                "session_token",
                &if has_session { "<redacted>" } else { "<none>" },
            )
            .field(
                "access_key",
                &if has_access_key { "<redacted>" } else { "<none>" },
            )
            .finish()
    }
}

impl HubClient {
    pub fn new(hub_url: Url, secret_key: SecretKey) -> Result<Self, HubClientError> {
        #[allow(deprecated)]
        let _ = rustls::crypto::ring::default_provider().install_default();
        let http = reqwest::Client::builder()
            .no_proxy()
            .connect_timeout(std::time::Duration::from_secs(6))
            .timeout(std::time::Duration::from_secs(12))
            .pool_idle_timeout(std::time::Duration::from_secs(15))
            .tcp_keepalive(std::time::Duration::from_secs(15))
            .redirect(reqwest::redirect::Policy::none())
            .build()?;
        Ok(Self {
            http,
            hub_url,
            secret_key,
            session_token: Arc::new(RwLock::new(None)),
            access_key: Arc::new(RwLock::new(None)),
        })
    }

    pub fn hub_url(&self) -> &Url {
        &self.hub_url
    }

    pub fn node_id(&self) -> EndpointId {
        self.secret_key.public()
    }

    pub fn secret_key_bytes(&self) -> [u8; 32] {
        self.secret_key.to_bytes()
    }

    pub fn set_session_token(&self, token: Option<String>) {
        *self.session_token.write().unwrap_or_else(|e| e.into_inner()) = token;
    }

    pub fn session_token(&self) -> Option<String> {
        self.session_token
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub fn set_access_key(&self, key: Option<String>) {
        *self.access_key.write().unwrap_or_else(|e| e.into_inner()) =
            key.and_then(|k| {
                let trimmed = k.trim().to_owned();
                if trimmed.is_empty() { None } else { Some(trimmed) }
            });
    }

    pub fn access_key(&self) -> Option<String> {
        self.access_key
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    fn endpoint_url(&self, path: &str) -> Result<Url, HubClientError> {
        let mut base = self.hub_url.clone();
        base.set_query(None);
        base.set_fragment(None);
        if !base.path().ends_with('/') {
            let new_path = format!("{}/", base.path());
            base.set_path(&new_path);
        }
        base.join(path.trim_start_matches('/'))
            .map_err(|e| HubClientError::InvalidUrl(e.to_string()))
    }

    async fn read_response_bytes_capped(
        mut resp: reqwest::Response,
        max_bytes: usize,
    ) -> Result<Vec<u8>, HubClientError> {
        let status = resp.status();
        if let Some(len) = resp.content_length() {
            if len > max_bytes as u64 {
                return Err(HubClientError::Api {
                    status,
                    message: format!("response body exceeds limit ({len} > {max_bytes} bytes)"),
                });
            }
        }
        let initial_cap = resp
            .content_length()
            .map(|n| (n as usize).min(max_bytes).min(1024 * 1024))
            .unwrap_or(0);
        let mut buf = Vec::with_capacity(initial_cap);
        while let Some(chunk) = resp.chunk().await? {
            if buf.len().saturating_add(chunk.len()) > max_bytes {
                return Err(HubClientError::Api {
                    status,
                    message: format!("response body exceeds limit ({max_bytes} bytes)"),
                });
            }
            buf.extend_from_slice(&chunk);
        }
        Ok(buf)
    }

    async fn decode_response<T: DeserializeOwned>(
        resp: reqwest::Response,
    ) -> Result<T, HubClientError> {
        let status = resp.status();
        let bytes = Self::read_response_bytes_capped(resp, MAX_JSON_RESPONSE_BYTES).await?;
        if !status.is_success() {
            let msg = serde_json::from_slice::<serde_json::Value>(&bytes)
                .ok()
                .and_then(|v| {
                    v.get("message")
                        .or_else(|| v.get("error"))
                        .and_then(|x| x.as_str())
                        .map(str::to_owned)
                })
                .unwrap_or_else(|| String::from_utf8_lossy(&bytes).into_owned());
            return Err(HubClientError::Api {
                status,
                message: msg,
            });
        }
        Ok(serde_json::from_slice(&bytes)?)
    }

    async fn send_unsigned<B: Serialize, R: DeserializeOwned>(
        &self,
        method: Method,
        path: &str,
        body: Option<&B>,
        bearer: Option<&str>,
    ) -> Result<R, HubClientError> {
        let url = self.endpoint_url(path)?;
        let mut req = self.http.request(method, url);
        if let Some(tok) = bearer {
            req = req.bearer_auth(tok);
        }
        if let Some(payload) = body {
            req = req.json(payload);
        }
        let resp = req.send().await?;
        Self::decode_response(resp).await
    }

    async fn send_signed<B: Serialize, R: DeserializeOwned>(
        &self,
        method: Method,
        path: &str,
        body: Option<&B>,
        include_session: bool,
    ) -> Result<R, HubClientError> {
        self.send_signed_with_extra(method, path, body, include_session, None)
            .await
    }

    async fn send_signed_with_extra<B: Serialize, R: DeserializeOwned>(
        &self,
        method: Method,
        path: &str,
        body: Option<&B>,
        include_session: bool,
        hub_key: Option<&str>,
    ) -> Result<R, HubClientError> {
        let url = self.endpoint_url(path)?;
        let path_and_query = match url.query() {
            Some(q) => format!("{}?{q}", url.path()),
            None => url.path().to_owned(),
        };
        let raw_body = match body {
            Some(payload) => serde_json::to_vec(payload)?,
            None => Vec::new(),
        };
        let timestamp = Utc::now().timestamp();
        let nonce = Uuid::new_v4().to_string();
        let signed = sign_http_request(
            &self.secret_key,
            method.as_str(),
            &path_and_query,
            timestamp,
            &nonce,
            &raw_body,
        );

        let mut req = self
            .http
            .request(method, url)
            .header(HEADER_NODE_ID, signed.node_id)
            .header(HEADER_TIMESTAMP, signed.timestamp.to_string())
            .header(HEADER_NONCE, signed.nonce)
            .header(HEADER_SIGNATURE, signed.signature);

        if include_session {
            if let Some(tok) = self.session_token() {
                req = req.bearer_auth(tok);
            }
        }
        if let Some(key) = hub_key {
            req = req.header(HEADER_HUB_KEY, key);
        }
        if body.is_some() {
            req = req
                .header(reqwest::header::CONTENT_TYPE, "application/json")
                .body(raw_body);
        }

        let resp = req.send().await?;
        Self::decode_response(resp).await
    }

    pub async fn hub_info(&self) -> Result<HubInfoResponse, HubClientError> {
        self.send_unsigned::<(), HubInfoResponse>(Method::GET, "/api/v1/hub/info", None, None)
            .await
    }

    pub async fn register_account(
        &self,
        handle: &str,
        password: &str,
    ) -> Result<AuthResponse, HubClientError> {
        let req = AuthRequest {
            handle: handle.to_owned(),
            password: password.to_owned(),
        };
        let resp: AuthResponse = self
            .send_unsigned(Method::POST, "/api/v1/auth/register", Some(&req), None)
            .await?;
        self.set_session_token(Some(resp.session_token.clone()));
        Ok(resp)
    }

    pub async fn register_account_ex(
        &self,
        req: &RegisterAccountRequest,
    ) -> Result<AuthResponse, HubClientError> {
        let resp: AuthResponse = self
            .send_unsigned(Method::POST, "/api/v1/auth/register", Some(req), None)
            .await?;
        self.set_session_token(Some(resp.session_token.clone()));
        Ok(resp)
    }

    pub async fn send_email_code(
        &self,
        req: &SendEmailCodeRequest,
    ) -> Result<SendEmailCodeResponse, HubClientError> {
        self.send_unsigned(
            Method::POST,
            "/api/v1/auth/email/send-code",
            Some(req),
            None,
        )
        .await
    }

    pub async fn login_with_email_code(
        &self,
        req: &EmailCodeLoginRequest,
    ) -> Result<AuthResponse, HubClientError> {
        let resp: AuthResponse = self
            .send_unsigned(Method::POST, "/api/v1/auth/email/login", Some(req), None)
            .await?;
        self.set_session_token(Some(resp.session_token.clone()));
        Ok(resp)
    }

    pub async fn start_oauth(
        &self,
        provider: &str,
        req: &OAuthStartRequest,
    ) -> Result<OAuthStartResponse, HubClientError> {
        let provider_seg = encode_path_segment(provider);
        let path = format!("/api/v1/auth/oauth/{provider_seg}/start");
        self.send_unsigned(Method::POST, &path, Some(req), None)
            .await
    }

    pub async fn poll_oauth(
        &self,
        req: &OAuthPollRequest,
    ) -> Result<OAuthPollResponse, HubClientError> {
        let resp: OAuthPollResponse = self
            .send_unsigned(Method::POST, "/api/v1/auth/oauth/poll", Some(req), None)
            .await?;
        if let Some(auth) = resp.auth.as_ref() {
            self.set_session_token(Some(auth.session_token.clone()));
        }
        Ok(resp)
    }

    pub async fn login(&self, handle: &str, password: &str) -> Result<AuthResponse, HubClientError> {
        let req = AuthRequest {
            handle: handle.to_owned(),
            password: password.to_owned(),
        };
        let resp: AuthResponse = self
            .send_unsigned(Method::POST, "/api/v1/auth/login", Some(&req), None)
            .await?;
        self.set_session_token(Some(resp.session_token.clone()));
        Ok(resp)
    }

    pub async fn logout(&self) -> Result<(), HubClientError> {
        let Some(tok) = self.session_token() else {
            return Ok(());
        };
        // Always clear local session token even if the remote HTTP logout fails.
        self.set_session_token(None);
        let _: serde_json::Value = self
            .send_unsigned::<(), serde_json::Value>(
                Method::POST,
                "/api/v1/auth/logout",
                None,
                Some(&tok),
            )
            .await?;
        Ok(())
    }

    /// Dual-authenticated device registration: requires active Account session AND Ed25519 signature.
    pub async fn register_device(
        &self,
        req: &RegisterDeviceRequest,
    ) -> Result<DeviceView, HubClientError> {
        self.send_signed(Method::POST, "/api/v1/devices/register", Some(req), true)
            .await
    }

    /// Accountless device enrollment: authenticated purely by Ed25519 device signature
    /// (plus optional static hub access key).
    pub async fn enroll_device(
        &self,
        req: &RegisterDeviceRequest,
    ) -> Result<DeviceView, HubClientError> {
        let key = self.access_key();
        self.send_signed_with_extra(
            Method::POST,
            "/api/v1/devices/enroll",
            Some(req),
            false,
            key.as_deref(),
        )
        .await
    }

    pub async fn list_nodes(&self) -> Result<NodeListResponse, HubClientError> {
        self.send_signed::<(), NodeListResponse>(Method::GET, "/api/v1/nodes", None, false)
            .await
    }

    pub async fn publish_addr(
        &self,
        req: &UpdateEndpointAddrRequest,
    ) -> Result<NodeAddrResponse, HubClientError> {
        self.send_signed(Method::PUT, "/api/v1/nodes/self/addr", Some(req), false)
            .await
    }

    pub async fn resolve_addr(&self, node_id: &str) -> Result<NodeAddrResponse, HubClientError> {
        let node_id = encode_path_segment(node_id);
        let path = format!("/api/v1/nodes/{node_id}/addr");
        self.send_signed::<(), NodeAddrResponse>(Method::GET, &path, None, false)
            .await
    }

    pub async fn patch_device(
        &self,
        node_id: &str,
        req: &PatchDeviceRequest,
    ) -> Result<DeviceView, HubClientError> {
        let node_id = encode_path_segment(node_id);
        let path = format!("/api/v1/devices/{node_id}");
        self.send_signed(Method::PATCH, &path, Some(req), true)
            .await
    }

    pub async fn revoke_device(
        &self,
        node_id: &str,
    ) -> Result<RevokeDeviceResponse, HubClientError> {
        let node_id = encode_path_segment(node_id);
        let path = format!("/api/v1/devices/{node_id}/revoke");
        self.send_signed::<(), RevokeDeviceResponse>(Method::POST, &path, None, true)
            .await
    }

    pub async fn set_device_mesh_ip(
        &self,
        node_id: &str,
        mesh_ip: &str,
        swap: bool,
    ) -> Result<crate::proto::SetDeviceMeshIpResponse, HubClientError> {
        let node_id = encode_path_segment(node_id);
        let path = format!("/api/v1/devices/{node_id}/ip");
        let req = crate::proto::SetDeviceMeshIpRequest {
            mesh_ip: mesh_ip.to_owned(),
            swap,
        };
        self.send_signed(Method::PATCH, &path, Some(&req), true)
            .await
    }

    pub async fn compact_mesh_ips(
        &self,
    ) -> Result<crate::proto::CompactMeshIpsResponse, HubClientError> {
        self.send_signed::<(), crate::proto::CompactMeshIpsResponse>(
            Method::POST,
            "/api/v1/devices/compact-ips",
            None,
            true,
        )
        .await
    }

    pub async fn create_pair_invite(
        &self,
        req: &CreatePairInviteRequest,
    ) -> Result<CreatePairInviteResponse, HubClientError> {
        self.send_signed(Method::POST, "/api/v1/peers/invites", Some(req), false)
            .await
    }

    pub async fn redeem_pair_invite(
        &self,
        code: &str,
    ) -> Result<crate::proto::PeerGrantView, HubClientError> {
        let req = RedeemPairInviteRequest {
            code: code.to_owned(),
        };
        self.send_signed(
            Method::POST,
            "/api/v1/peers/invites/redeem",
            Some(&req),
            false,
        )
        .await
    }

    pub async fn list_grants(&self) -> Result<PeerGrantsResponse, HubClientError> {
        self.send_signed::<(), PeerGrantsResponse>(
            Method::GET,
            "/api/v1/peers/grants",
            None,
            false,
        )
        .await
    }

    pub async fn revoke_grant(&self, grant_id: &str) -> Result<(), HubClientError> {
        let grant_id = encode_path_segment(grant_id);
        let path = format!("/api/v1/peers/grants/{grant_id}");
        let _: serde_json::Value = self
            .send_signed::<(), serde_json::Value>(Method::DELETE, &path, None, false)
            .await?;
        Ok(())
    }

    // ------------------------------------------------------------------------
    // Phase 2: Agent Collaboration Groups & Bell WebSocket
    // ------------------------------------------------------------------------

    pub fn signed_ws_events_url_and_headers(
        &self,
    ) -> Result<(String, SignedRequestHeaders), HubClientError> {
        let mut ws_url = self.endpoint_url("/api/v1/events")?;
        let next_scheme = match ws_url.scheme() {
            "https" => "wss",
            "http" => "ws",
            other => {
                return Err(HubClientError::InvalidUrl(format!(
                    "unsupported hub scheme '{other}'"
                )));
            }
        };
        ws_url
            .set_scheme(next_scheme)
            .map_err(|_| HubClientError::InvalidUrl("failed to build ws URL".into()))?;
        let path_and_query = match ws_url.query() {
            Some(q) => format!("{}?{q}", ws_url.path()),
            None => ws_url.path().to_owned(),
        };
        let timestamp = Utc::now().timestamp();
        let nonce = Uuid::new_v4().to_string();
        let signed = sign_http_request(
            &self.secret_key,
            "GET",
            &path_and_query,
            timestamp,
            &nonce,
            &[],
        );
        Ok((ws_url.to_string(), signed))
    }

    pub async fn create_group(&self, req: &CreateGroupRequest) -> Result<GroupView, HubClientError> {
        self.send_signed(Method::POST, "/api/v1/groups", Some(req), false)
            .await
    }

    pub async fn list_groups(
        &self,
        scope: Option<&str>,
    ) -> Result<GroupListResponse, HubClientError> {
        let path = match scope.map(str::trim).filter(|s| !s.is_empty()) {
            Some(s) => format!("/api/v1/groups?scope={}", encode_path_segment(s)),
            None => "/api/v1/groups".to_owned(),
        };
        self.send_signed::<(), GroupListResponse>(Method::GET, &path, None, false)
            .await
    }

    pub async fn get_group(&self, group_id: &str) -> Result<GroupView, HubClientError> {
        let group_id = encode_path_segment(group_id);
        let path = format!("/api/v1/groups/{group_id}");
        self.send_signed::<(), GroupView>(Method::GET, &path, None, false)
            .await
    }

    pub async fn update_group(
        &self,
        group_id: &str,
        req: &UpdateGroupRequest,
    ) -> Result<GroupView, HubClientError> {
        let group_id = encode_path_segment(group_id);
        let path = format!("/api/v1/groups/{group_id}");
        self.send_signed(Method::PATCH, &path, Some(req), false)
            .await
    }

    pub async fn delete_group(&self, group_id: &str) -> Result<(), HubClientError> {
        let group_id = encode_path_segment(group_id);
        let path = format!("/api/v1/groups/{group_id}");
        let _: Value = self
            .send_signed::<(), Value>(Method::DELETE, &path, None, false)
            .await?;
        Ok(())
    }

    pub async fn list_group_members(
        &self,
        group_id: &str,
    ) -> Result<GroupMembersResponse, HubClientError> {
        let group_id = encode_path_segment(group_id);
        let path = format!("/api/v1/groups/{group_id}/members");
        self.send_signed::<(), GroupMembersResponse>(Method::GET, &path, None, false)
            .await
    }

    pub async fn update_group_member(
        &self,
        group_id: &str,
        node_id: &str,
        body: &UpdateGroupMemberBody,
    ) -> Result<GroupMemberView, HubClientError> {
        let group_id = encode_path_segment(group_id);
        let node_id = encode_path_segment(node_id);
        let path = format!("/api/v1/groups/{group_id}/members/{node_id}");
        self.send_signed(Method::PATCH, &path, Some(body), false)
            .await
    }

    pub async fn remove_group_member(
        &self,
        group_id: &str,
        node_id: &str,
    ) -> Result<(), HubClientError> {
        let group_id = encode_path_segment(group_id);
        let node_id = encode_path_segment(node_id);
        let path = format!("/api/v1/groups/{group_id}/members/{node_id}");
        let _: serde_json::Value = self
            .send_signed::<(), serde_json::Value>(Method::DELETE, &path, None, false)
            .await?;
        Ok(())
    }

    pub async fn list_group_agents(
        &self,
        group_id: &str,
    ) -> Result<GroupAgentsResponse, HubClientError> {
        let group_id = encode_path_segment(group_id);
        let path = format!("/api/v1/groups/{group_id}/agents");
        self.send_signed::<(), GroupAgentsResponse>(Method::GET, &path, None, false)
            .await
    }

    pub async fn add_group_agent(
        &self,
        group_id: &str,
        body: &AddGroupAgentRequest,
    ) -> Result<GroupAgentView, HubClientError> {
        let group_id = encode_path_segment(group_id);
        let path = format!("/api/v1/groups/{group_id}/agents");
        self.send_signed(Method::POST, &path, Some(body), false)
            .await
    }

    pub async fn update_group_agent(
        &self,
        group_id: &str,
        node_id: &str,
        agent_id: &str,
        body: &UpdateGroupAgentRequest,
    ) -> Result<GroupAgentView, HubClientError> {
        let group_id = encode_path_segment(group_id);
        let node_id = encode_path_segment(node_id);
        let agent_id = encode_path_segment(agent_id);
        let path = format!("/api/v1/groups/{group_id}/agents/{node_id}/{agent_id}");
        self.send_signed(Method::PATCH, &path, Some(body), false)
            .await
    }

    pub async fn remove_group_agent(
        &self,
        group_id: &str,
        node_id: &str,
        agent_id: &str,
    ) -> Result<(), HubClientError> {
        let group_id = encode_path_segment(group_id);
        let node_id = encode_path_segment(node_id);
        let agent_id = encode_path_segment(agent_id);
        let path = format!("/api/v1/groups/{group_id}/agents/{node_id}/{agent_id}");
        let _: serde_json::Value = self
            .send_signed::<(), serde_json::Value>(Method::DELETE, &path, None, false)
            .await?;
        Ok(())
    }

    pub async fn request_join_group(
        &self,
        group_id: &str,
        message: impl Into<String>,
    ) -> Result<JoinRequestView, HubClientError> {
        let group_id = encode_path_segment(group_id);
        let path = format!("/api/v1/groups/{group_id}/join-requests");
        let body = JoinGroupRequestBody {
            message: message.into(),
        };
        self.send_signed(Method::POST, &path, Some(&body), false)
            .await
    }

    pub async fn list_join_requests(
        &self,
        group_id: &str,
    ) -> Result<JoinRequestListResponse, HubClientError> {
        let group_id = encode_path_segment(group_id);
        let path = format!("/api/v1/groups/{group_id}/join-requests");
        self.send_signed::<(), JoinRequestListResponse>(Method::GET, &path, None, false)
            .await
    }

    pub async fn review_join_request(
        &self,
        group_id: &str,
        request_id: &str,
        body: &ReviewJoinRequestBody,
    ) -> Result<JoinRequestView, HubClientError> {
        let group_id = encode_path_segment(group_id);
        let request_id = encode_path_segment(request_id);
        let path = format!("/api/v1/groups/{group_id}/join-requests/{request_id}/review");
        self.send_signed(Method::POST, &path, Some(body), false)
            .await
    }

    pub async fn pull_group_events(
        &self,
        group_id: &str,
        after_seq: i64,
        limit: u32,
    ) -> Result<GroupCatchupResponse, HubClientError> {
        self.pull_group_events_page(group_id, after_seq, None, limit)
            .await
    }

    pub async fn pull_group_events_page(
        &self,
        group_id: &str,
        after_seq: i64,
        before_seq: Option<i64>,
        limit: u32,
    ) -> Result<GroupCatchupResponse, HubClientError> {
        let group_id = encode_path_segment(group_id);
        let mut path =
            format!("/api/v1/groups/{group_id}/events?after_seq={after_seq}&limit={limit}");
        if let Some(before) = before_seq {
            path.push_str(&format!("&before_seq={before}"));
        }
        self.send_signed::<(), GroupCatchupResponse>(Method::GET, &path, None, false)
            .await
    }

    pub async fn post_group_event(
        &self,
        group_id: &str,
        body: &PostGroupEventRequest,
    ) -> Result<GroupEventView, HubClientError> {
        let group_id = encode_path_segment(group_id);
        let path = format!("/api/v1/groups/{group_id}/events");
        self.send_signed(Method::POST, &path, Some(body), false)
            .await
    }

    pub async fn post_group_typing(
        &self,
        group_id: &str,
        body: &PostGroupTypingRequest,
    ) -> Result<(), HubClientError> {
        let group_id = encode_path_segment(group_id);
        let path = format!("/api/v1/groups/{group_id}/typing");
        let _: serde_json::Value = self
            .send_signed(Method::POST, &path, Some(body), false)
            .await?;
        Ok(())
    }

    pub async fn post_group_summary(
        &self,
        group_id: &str,
        body: &PostGroupSummaryRequest,
    ) -> Result<GroupSummaryView, HubClientError> {
        let group_id = encode_path_segment(group_id);
        let path = format!("/api/v1/groups/{group_id}/summaries");
        self.send_signed(Method::POST, &path, Some(body), false)
            .await
    }

    pub async fn list_group_tasks(
        &self,
        group_id: &str,
    ) -> Result<GroupTaskListResponse, HubClientError> {
        let group_id = encode_path_segment(group_id);
        let path = format!("/api/v1/groups/{group_id}/tasks");
        self.send_signed::<(), GroupTaskListResponse>(Method::GET, &path, None, false)
            .await
    }

    pub async fn create_group_task(
        &self,
        group_id: &str,
        body: &CreateGroupTaskRequest,
    ) -> Result<GroupTaskView, HubClientError> {
        let group_id = encode_path_segment(group_id);
        let path = format!("/api/v1/groups/{group_id}/tasks");
        self.send_signed(Method::POST, &path, Some(body), false)
            .await
    }

    pub async fn claim_group_task(
        &self,
        group_id: &str,
        task_id: &str,
        lease_secs: Option<i64>,
    ) -> Result<GroupTaskView, HubClientError> {
        let group_id = encode_path_segment(group_id);
        let task_id = encode_path_segment(task_id);
        let path = format!("/api/v1/groups/{group_id}/tasks/{task_id}/claim");
        let body = ClaimGroupTaskRequest { lease_secs };
        self.send_signed(Method::POST, &path, Some(&body), false)
            .await
    }

    pub async fn submit_group_task(
        &self,
        group_id: &str,
        task_id: &str,
        body: &SubmitGroupTaskResultRequest,
    ) -> Result<GroupTaskView, HubClientError> {
        let group_id = encode_path_segment(group_id);
        let task_id = encode_path_segment(task_id);
        let path = format!("/api/v1/groups/{group_id}/tasks/{task_id}/submit");
        self.send_signed(Method::POST, &path, Some(body), false)
            .await
    }

    pub async fn review_group_task(
        &self,
        group_id: &str,
        task_id: &str,
        body: &ReviewGroupTaskRequest,
    ) -> Result<GroupTaskView, HubClientError> {
        let group_id = encode_path_segment(group_id);
        let task_id = encode_path_segment(task_id);
        let path = format!("/api/v1/groups/{group_id}/tasks/{task_id}/review");
        self.send_signed(Method::POST, &path, Some(body), false)
            .await
    }

    pub async fn list_group_files(
        &self,
        group_id: &str,
        limit: u32,
    ) -> Result<GroupFilesResponse, HubClientError> {
        let group_id = encode_path_segment(group_id);
        let path = format!("/api/v1/groups/{group_id}/files?limit={limit}");
        self.send_signed::<(), GroupFilesResponse>(Method::GET, &path, None, false)
            .await
    }

    pub async fn upload_group_file(
        &self,
        group_id: &str,
        raw_bytes: Vec<u8>,
        meta: &UploadGroupFileMeta,
    ) -> Result<GroupFileView, HubClientError> {
        let group_id = encode_path_segment(group_id);
        let path = format!("/api/v1/groups/{group_id}/files");
        let url = self.endpoint_url(&path)?;
        let path_and_query = match url.query() {
            Some(q) => format!("{}?{q}", url.path()),
            None => url.path().to_owned(),
        };
        let timestamp = Utc::now().timestamp();
        let nonce = Uuid::new_v4().to_string();
        let signed = sign_http_request(
            &self.secret_key,
            Method::POST.as_str(),
            &path_and_query,
            timestamp,
            &nonce,
            &raw_bytes,
        );
        let meta_b64 = B64_URL.encode(serde_json::to_vec(meta)?);

        let resp = self
            .http
            .post(url)
            .timeout(FILE_TRANSFER_TIMEOUT)
            .header(HEADER_NODE_ID, signed.node_id)
            .header(HEADER_TIMESTAMP, signed.timestamp.to_string())
            .header(HEADER_NONCE, signed.nonce)
            .header(HEADER_SIGNATURE, signed.signature)
            .header(HEADER_FILE_META, meta_b64)
            .header(reqwest::header::CONTENT_TYPE, "application/octet-stream")
            .body(raw_bytes)
            .send()
            .await?;
        Self::decode_response(resp).await
    }

    pub async fn download_group_file(
        &self,
        group_id: &str,
        file_id: &str,
    ) -> Result<(Option<GroupFileView>, Vec<u8>), HubClientError> {
        let group_id = encode_path_segment(group_id);
        let file_id = encode_path_segment(file_id);
        let path = format!("/api/v1/groups/{group_id}/files/{file_id}");
        let url = self.endpoint_url(&path)?;
        let path_and_query = match url.query() {
            Some(q) => format!("{}?{q}", url.path()),
            None => url.path().to_owned(),
        };
        let timestamp = Utc::now().timestamp();
        let nonce = Uuid::new_v4().to_string();
        let signed = sign_http_request(
            &self.secret_key,
            Method::GET.as_str(),
            &path_and_query,
            timestamp,
            &nonce,
            &[],
        );

        let resp = self
            .http
            .get(url)
            .timeout(FILE_TRANSFER_TIMEOUT)
            .header(HEADER_NODE_ID, signed.node_id)
            .header(HEADER_TIMESTAMP, signed.timestamp.to_string())
            .header(HEADER_NONCE, signed.nonce)
            .header(HEADER_SIGNATURE, signed.signature)
            .send()
            .await?;
        let status = resp.status();
        if !status.is_success() {
            let err_bytes = Self::read_response_bytes_capped(resp, MAX_JSON_RESPONSE_BYTES)
                .await
                .unwrap_or_default();
            let message = serde_json::from_slice::<serde_json::Value>(&err_bytes)
                .ok()
                .and_then(|v| {
                    v.get("message")
                        .or_else(|| v.get("error"))
                        .and_then(|m| m.as_str())
                        .map(str::to_owned)
                })
                .unwrap_or_else(|| String::from_utf8_lossy(&err_bytes).into_owned());
            return Err(HubClientError::Api { status, message });
        }
        let meta_view = resp
            .headers()
            .get(HEADER_FILE_META)
            .and_then(|v| v.to_str().ok())
            .and_then(|b64| B64_URL.decode(b64.trim()).ok())
            .and_then(|bytes| serde_json::from_slice::<GroupFileView>(&bytes).ok());
        let bytes = Self::read_response_bytes_capped(resp, MAX_FILE_DOWNLOAD_BYTES).await?;
        Ok((meta_view, bytes))
    }

    pub async fn delete_group_file(
        &self,
        group_id: &str,
        file_id: &str,
    ) -> Result<(), HubClientError> {
        let group_id = encode_path_segment(group_id);
        let file_id = encode_path_segment(file_id);
        let path = format!("/api/v1/groups/{group_id}/files/{file_id}");
        let _: serde_json::Value = self
            .send_signed::<(), serde_json::Value>(Method::DELETE, &path, None, false)
            .await?;
        Ok(())
    }

    // ------------------------------------------------------------------------
    // Optional Account Unbind, Multi-Group Device Mesh, & Standalone Remote Control
    // ------------------------------------------------------------------------

    /// Detaches this device from its bound password account back to an isolated anonymous
    /// device identity, removing it from the previous account's default personal mesh group.
    pub async fn unbind_device(&self) -> Result<DeviceView, HubClientError> {
        let dev = self
            .send_signed::<(), DeviceView>(Method::POST, "/api/v1/devices/self/unbind", None, true)
            .await?;
        self.set_session_token(None);
        Ok(dev)
    }

    pub async fn create_mesh_group(
        &self,
        req: &CreateMeshGroupRequest,
    ) -> Result<MeshGroupView, HubClientError> {
        self.send_signed(Method::POST, "/api/v1/mesh-groups", Some(req), false)
            .await
    }

    pub async fn list_mesh_groups(&self) -> Result<MeshGroupListResponse, HubClientError> {
        self.send_signed::<(), MeshGroupListResponse>(Method::GET, "/api/v1/mesh-groups", None, false)
            .await
    }

    pub async fn get_mesh_group(&self, group_id: &str) -> Result<MeshGroupView, HubClientError> {
        let group_id = encode_path_segment(group_id);
        let path = format!("/api/v1/mesh-groups/{group_id}");
        self.send_signed::<(), MeshGroupView>(Method::GET, &path, None, false)
            .await
    }

    pub async fn update_mesh_group(
        &self,
        group_id: &str,
        req: &UpdateMeshGroupRequest,
    ) -> Result<MeshGroupView, HubClientError> {
        let group_id = encode_path_segment(group_id);
        let path = format!("/api/v1/mesh-groups/{group_id}");
        self.send_signed(Method::PATCH, &path, Some(req), false)
            .await
    }

    pub async fn delete_mesh_group(&self, group_id: &str) -> Result<(), HubClientError> {
        let group_id = encode_path_segment(group_id);
        let path = format!("/api/v1/mesh-groups/{group_id}");
        let _: Value = self
            .send_signed::<(), Value>(Method::DELETE, &path, None, false)
            .await?;
        Ok(())
    }

    pub async fn create_mesh_group_invite(
        &self,
        group_id: &str,
        req: &CreateMeshGroupInviteRequest,
    ) -> Result<MeshGroupInviteView, HubClientError> {
        let group_id = encode_path_segment(group_id);
        let path = format!("/api/v1/mesh-groups/{group_id}/invites");
        self.send_signed(Method::POST, &path, Some(req), false)
            .await
    }

    pub async fn revoke_mesh_group_invite(
        &self,
        group_id: &str,
        invite_id: &str,
    ) -> Result<(), HubClientError> {
        let group_id = encode_path_segment(group_id);
        let invite_id = encode_path_segment(invite_id);
        let path = format!("/api/v1/mesh-groups/{group_id}/invites/{invite_id}");
        let _: Value = self
            .send_signed::<(), Value>(Method::DELETE, &path, None, false)
            .await?;
        Ok(())
    }

    pub async fn join_mesh_group(&self, code: &str) -> Result<MeshGroupView, HubClientError> {
        let body = JoinMeshGroupRequest {
            code: code.to_owned(),
        };
        self.send_signed(Method::POST, "/api/v1/mesh-groups/join", Some(&body), false)
            .await
    }

    pub async fn update_mesh_group_member(
        &self,
        group_id: &str,
        node_id: &str,
        role: MeshGroupRole,
    ) -> Result<MeshGroupMemberView, HubClientError> {
        let group_id = encode_path_segment(group_id);
        let node_id = encode_path_segment(node_id);
        let path = format!("/api/v1/mesh-groups/{group_id}/members/{node_id}");
        let body = UpdateMeshGroupMemberRequest { role };
        self.send_signed(Method::PATCH, &path, Some(&body), false)
            .await
    }

    pub async fn remove_mesh_group_member(
        &self,
        group_id: &str,
        node_id: &str,
    ) -> Result<(), HubClientError> {
        let group_id = encode_path_segment(group_id);
        let node_id = encode_path_segment(node_id);
        let path = format!("/api/v1/mesh-groups/{group_id}/members/{node_id}");
        let _: Value = self
            .send_signed::<(), Value>(Method::DELETE, &path, None, false)
            .await?;
        Ok(())
    }

    pub async fn get_control_invites(&self) -> Result<ControlInvitesResponse, HubClientError> {
        self.send_signed::<(), ControlInvitesResponse>(
            Method::GET,
            "/api/v1/control/invites",
            None,
            false,
        )
        .await
    }

    pub async fn refresh_control_invite(
        &self,
        kind: ControlInviteKind,
    ) -> Result<ControlInviteView, HubClientError> {
        let body = RefreshControlInviteRequest { kind };
        self.send_signed(
            Method::POST,
            "/api/v1/control/invites/refresh",
            Some(&body),
            false,
        )
        .await
    }

    pub async fn set_control_invite_enabled(
        &self,
        kind: ControlInviteKind,
        enabled: bool,
    ) -> Result<ControlInviteView, HubClientError> {
        let body = UpdateControlInviteRequest { kind, enabled };
        self.send_signed(Method::PATCH, "/api/v1/control/invites", Some(&body), false)
            .await
    }

    pub async fn redeem_control_invite(
        &self,
        code: &str,
    ) -> Result<RedeemControlInviteResponse, HubClientError> {
        let body = RedeemControlInviteRequest {
            code: code.to_owned(),
        };
        self.send_signed(
            Method::POST,
            "/api/v1/control/invites/redeem",
            Some(&body),
            false,
        )
        .await
    }

    pub async fn list_control_sessions(&self) -> Result<ControlSessionsResponse, HubClientError> {
        self.send_signed::<(), ControlSessionsResponse>(
            Method::GET,
            "/api/v1/control/sessions",
            None,
            false,
        )
        .await
    }

    pub async fn revoke_control_session(&self, session_id: &str) -> Result<(), HubClientError> {
        let session_id = encode_path_segment(session_id);
        let path = format!("/api/v1/control/sessions/{session_id}");
        let _: Value = self
            .send_signed::<(), Value>(Method::DELETE, &path, None, false)
            .await?;
        Ok(())
    }

    pub async fn send_control_webrtc_signal(
        &self,
        req: &crate::proto::ControlWebRtcSignalRequest,
    ) -> Result<(), HubClientError> {
        let _: Value = self
            .send_signed(Method::POST, "/api/v1/control/webrtc/signal", Some(req), false)
            .await?;
        Ok(())
    }

    async fn send_admin<B: Serialize, R: DeserializeOwned>(
        &self,
        method: Method,
        path: &str,
        body: Option<&B>,
    ) -> Result<R, HubClientError> {
        let url = self.endpoint_url(path)?;
        let mut req = self.http.request(method, url);
        if let Some(key) = self.access_key() {
            req = req.header(HEADER_HUB_KEY, key);
        }
        if let Some(payload) = body {
            req = req.json(payload);
        }
        let resp = req.send().await?;
        Self::decode_response(resp).await
    }

    pub async fn admin_list_mesh_groups(&self) -> Result<MeshGroupListResponse, HubClientError> {
        self.send_admin::<(), MeshGroupListResponse>(Method::GET, "/api/v1/admin/mesh-groups", None)
            .await
    }

    pub async fn admin_create_mesh_group(
        &self,
        req: &AdminCreateMeshGroupRequest,
    ) -> Result<MeshGroupView, HubClientError> {
        self.send_admin(Method::POST, "/api/v1/admin/mesh-groups", Some(req))
            .await
    }

    pub async fn admin_add_mesh_group_member(
        &self,
        group_id: &str,
        node_id: &str,
        role: Option<MeshGroupRole>,
    ) -> Result<MeshGroupView, HubClientError> {
        let group_id = encode_path_segment(group_id);
        let path = format!("/api/v1/admin/mesh-groups/{group_id}/members");
        let body = AdminAddMeshGroupMemberRequest {
            node_id: node_id.to_owned(),
            role,
        };
        self.send_admin(Method::POST, &path, Some(&body)).await
    }

    pub async fn admin_remove_mesh_group_member(
        &self,
        group_id: &str,
        node_id: &str,
    ) -> Result<(), HubClientError> {
        let group_id = encode_path_segment(group_id);
        let node_id = encode_path_segment(node_id);
        let path = format!("/api/v1/admin/mesh-groups/{group_id}/members/{node_id}");
        let _: Value = self.send_admin::<(), Value>(Method::DELETE, &path, None).await?;
        Ok(())
    }

    pub async fn admin_delete_mesh_group(&self, group_id: &str) -> Result<(), HubClientError> {
        let group_id = encode_path_segment(group_id);
        let path = format!("/api/v1/admin/mesh-groups/{group_id}");
        let _: Value = self.send_admin::<(), Value>(Method::DELETE, &path, None).await?;
        Ok(())
    }

    // ========================================================================
    // Multi-Relay Registry (Peer-Contributed Server Hole-Punching & Relay)
    // ========================================================================

    pub async fn publish_self_relay(
        &self,
        req: &PublishRelayRequest,
    ) -> Result<RelayEndpointView, HubClientError> {
        let key = self.access_key();
        self.send_signed_with_extra(
            Method::PUT,
            "/api/v1/relays/self",
            Some(req),
            false,
            key.as_deref(),
        )
        .await
    }

    pub async fn delete_self_relay(&self) -> Result<(), HubClientError> {
        let _: Value = self
            .send_signed::<(), Value>(Method::DELETE, "/api/v1/relays/self", None, false)
            .await?;
        Ok(())
    }

    pub async fn list_relays(&self) -> Result<RelayListResponse, HubClientError> {
        self.send_signed::<(), RelayListResponse>(Method::GET, "/api/v1/relays", None, false)
            .await
    }

    pub async fn check_relay_peer_active(
        &self,
        target_node_id: &str,
    ) -> Result<bool, HubClientError> {
        let target_node_id = encode_path_segment(target_node_id);
        let path = format!("/api/v1/relays/authorize/{target_node_id}");
        let key = self.access_key();
        let resp: RelayPeerAuthorizeResponse = self
            .send_signed_with_extra::<(), RelayPeerAuthorizeResponse>(
                Method::GET,
                &path,
                None,
                false,
                key.as_deref(),
            )
            .await?;
        Ok(resp.active)
    }

    pub async fn list_domain_routes(&self) -> Result<DomainRouteListResponse, HubClientError> {
        self.send_signed::<(), DomainRouteListResponse>(
            Method::GET,
            "/api/v1/domain-routes",
            None,
            false,
        )
        .await
    }

    pub async fn create_domain_route(
        &self,
        body: &CreateDomainRouteRequest,
    ) -> Result<DomainRouteView, HubClientError> {
        self.send_signed(Method::POST, "/api/v1/domain-routes", Some(body), false)
            .await
    }

    pub async fn update_domain_route(
        &self,
        id: &str,
        body: &UpdateDomainRouteRequest,
    ) -> Result<DomainRouteView, HubClientError> {
        let id = encode_path_segment(id);
        let path = format!("/api/v1/domain-routes/{id}");
        self.send_signed(Method::PATCH, &path, Some(body), false)
            .await
    }

    pub async fn delete_domain_route(&self, id: &str) -> Result<(), HubClientError> {
        let id = encode_path_segment(id);
        let path = format!("/api/v1/domain-routes/{id}");
        let _: Value = self
            .send_signed::<(), Value>(Method::DELETE, &path, None, false)
            .await?;
        Ok(())
    }

    /// Resolves an enabled public domain slug for an edge Ingress node.
    pub async fn resolve_domain_route(
        &self,
        slug: &str,
    ) -> Result<DomainRouteResolveResponse, HubClientError> {
        let slug = encode_path_segment(slug);
        let path = format!("/api/v1/domain-routes/resolve/{slug}");
        let key = self.access_key();
        self.send_signed_with_extra::<(), DomainRouteResolveResponse>(
            Method::GET,
            &path,
            None,
            false,
            key.as_deref(),
        )
        .await
    }

    // ========================================================================
    // HubNet (Hub-Managed Global Private Network & Per-Device Private Domains)
    // ========================================================================

    /// Claims, updates, or clears (`None`) a device's globally unique private HubNet domain
    /// (`<slug>.<hubnet_suffix>` + wildcard `*.<slug>.<hubnet_suffix>`).
    pub async fn set_device_mesh_domain(
        &self,
        node_id: &str,
        mesh_domain: Option<&str>,
    ) -> Result<DeviceView, HubClientError> {
        let nid = encode_path_segment(node_id);
        let path = format!("/api/v1/devices/{nid}/domain");
        let req = SetDeviceMeshDomainRequest {
            mesh_domain: mesh_domain.map(str::to_owned),
        };
        self.send_signed(Method::PATCH, &path, Some(&req), true)
            .await
    }

    /// Resolves a HubNet peer on-demand by claimed private domain slug (e.g. `"las-test"`).
    pub async fn resolve_hubnet_domain(
        &self,
        domain: &str,
    ) -> Result<HubNetResolveResponse, HubClientError> {
        let encoded = encode_path_segment(domain.trim());
        let path = format!("/api/v1/hubnet/resolve?domain={encoded}");
        self.send_signed::<(), HubNetResolveResponse>(Method::GET, &path, None, false)
            .await
    }

    /// Resolves a HubNet peer on-demand by virtual mesh IPv4 (`10.123.x.y`).
    pub async fn resolve_hubnet_ip(
        &self,
        ip: std::net::Ipv4Addr,
    ) -> Result<HubNetResolveResponse, HubClientError> {
        let path = format!("/api/v1/hubnet/resolve?ip={ip}");
        self.send_signed::<(), HubNetResolveResponse>(Method::GET, &path, None, false)
            .await
    }

    /// Verifies an inbound HubNet peer's official `mesh_ip` on the Hub by `node_id`
    /// (anti-spoofing check for unsolicited cross-account `ALPN_TUN` packets).
    pub async fn resolve_hubnet_node_id(
        &self,
        node_id: &str,
    ) -> Result<HubNetResolveResponse, HubClientError> {
        let encoded = encode_path_segment(node_id.trim());
        let path = format!("/api/v1/hubnet/resolve?node_id={encoded}");
        self.send_signed::<(), HubNetResolveResponse>(Method::GET, &path, None, false)
            .await
    }

    /// Lists approved online apps in the HubNet Market (and optionally the caller's own
    /// pending/rejected submissions when `include_mine == true`).
    pub async fn list_hub_market_apps(
        &self,
        include_mine: bool,
    ) -> Result<HubMarketAppsResponse, HubClientError> {
        let path = if include_mine {
            "/api/v1/hubnet/apps?mine=1"
        } else {
            "/api/v1/hubnet/apps"
        };
        self.send_signed::<(), HubMarketAppsResponse>(Method::GET, path, None, false)
            .await
    }

    /// Submits or updates a hosted app on this device for HubNet Market review.
    pub async fn submit_hub_market_app(
        &self,
        req: &SubmitHubMarketAppRequest,
    ) -> Result<HubMarketAppView, HubClientError> {
        self.send_signed(Method::POST, "/api/v1/hubnet/apps", Some(req), false)
            .await
    }

    /// Withdraws a previously submitted HubNet Market app owned by this account.
    pub async fn withdraw_hub_market_app(&self, app_id: &str) -> Result<(), HubClientError> {
        let encoded = encode_path_segment(app_id.trim());
        let path = format!("/api/v1/hubnet/apps/{encoded}");
        let _: serde_json::Value = self
            .send_signed::<(), serde_json::Value>(Method::DELETE, &path, None, false)
            .await?;
        Ok(())
    }

    // ========================================================================
    // Hub App Store Local Package Distribution (.tar.gz Upload / Review / Install)
    // ========================================================================

    /// Lists approved local app packages in the Hub App Store (and optionally the caller's own
    /// pending/rejected/suspended submissions when `include_mine == true`).
    pub async fn list_hub_store_packages(
        &self,
        include_mine: bool,
    ) -> Result<HubStorePackagesResponse, HubClientError> {
        let path = if include_mine {
            "/api/v1/hubnet/packages?mine=1"
        } else {
            "/api/v1/hubnet/packages"
        };
        self.send_signed::<(), HubStorePackagesResponse>(Method::GET, path, None, false)
            .await
    }

    /// Uploads a `.tar.gz` local app bundle containing `APP.yaml` to the Hub App Store for review.
    pub async fn upload_hub_store_package(
        &self,
        archive_bytes: Vec<u8>,
        changelog: &str,
    ) -> Result<HubStorePackageView, HubClientError> {
        let path = "/api/v1/hubnet/packages";
        let url = self.endpoint_url(path)?;
        let path_and_query = match url.query() {
            Some(q) => format!("{}?{q}", url.path()),
            None => url.path().to_owned(),
        };
        let timestamp = Utc::now().timestamp();
        let nonce = Uuid::new_v4().to_string();
        let signed = sign_http_request(
            &self.secret_key,
            Method::POST.as_str(),
            &path_and_query,
            timestamp,
            &nonce,
            &archive_bytes,
        );
        let meta = UploadHubStorePackageMeta {
            changelog: changelog.trim().to_owned(),
        };
        let meta_b64 = B64_URL.encode(serde_json::to_vec(&meta)?);

        let resp = self
            .http
            .post(url)
            .timeout(FILE_TRANSFER_TIMEOUT)
            .header(HEADER_NODE_ID, signed.node_id)
            .header(HEADER_TIMESTAMP, signed.timestamp.to_string())
            .header(HEADER_NONCE, signed.nonce)
            .header(HEADER_SIGNATURE, signed.signature)
            .header(HEADER_PACKAGE_META, meta_b64)
            .header(reqwest::header::CONTENT_TYPE, "application/gzip")
            .body(archive_bytes)
            .send()
            .await?;
        Self::decode_response(resp).await
    }

    /// Downloads an approved (or caller-owned) local app package `.tar.gz` archive from Hub.
    pub async fn download_hub_store_package(
        &self,
        app_id: &str,
        version: &str,
    ) -> Result<(Option<HubStorePackageView>, Vec<u8>), HubClientError> {
        let app_id = encode_path_segment(app_id.trim());
        let version = encode_path_segment(version.trim());
        let path = format!("/api/v1/hubnet/packages/{app_id}/{version}/download");
        let url = self.endpoint_url(&path)?;
        let path_and_query = match url.query() {
            Some(q) => format!("{}?{q}", url.path()),
            None => url.path().to_owned(),
        };
        let timestamp = Utc::now().timestamp();
        let nonce = Uuid::new_v4().to_string();
        let signed = sign_http_request(
            &self.secret_key,
            Method::GET.as_str(),
            &path_and_query,
            timestamp,
            &nonce,
            &[],
        );

        let resp = self
            .http
            .get(url)
            .timeout(FILE_TRANSFER_TIMEOUT)
            .header(HEADER_NODE_ID, signed.node_id)
            .header(HEADER_TIMESTAMP, signed.timestamp.to_string())
            .header(HEADER_NONCE, signed.nonce)
            .header(HEADER_SIGNATURE, signed.signature)
            .send()
            .await?;
        let status = resp.status();
        if !status.is_success() {
            let err_bytes = Self::read_response_bytes_capped(resp, MAX_JSON_RESPONSE_BYTES)
                .await
                .unwrap_or_default();
            let message = serde_json::from_slice::<serde_json::Value>(&err_bytes)
                .ok()
                .and_then(|v| {
                    v.get("message")
                        .or_else(|| v.get("error"))
                        .and_then(|m| m.as_str())
                        .map(str::to_owned)
                })
                .unwrap_or_else(|| String::from_utf8_lossy(&err_bytes).into_owned());
            return Err(HubClientError::Api { status, message });
        }
        let meta_view = resp
            .headers()
            .get(HEADER_PACKAGE_META)
            .and_then(|v| v.to_str().ok())
            .and_then(|b64| B64_URL.decode(b64.trim()).ok())
            .and_then(|bytes| serde_json::from_slice::<HubStorePackageView>(&bytes).ok());
        let bytes = Self::read_response_bytes_capped(resp, MAX_FILE_DOWNLOAD_BYTES).await?;
        Ok((meta_view, bytes))
    }

    /// Withdraws a previously submitted local app package owned by this account.
    pub async fn withdraw_hub_store_package(&self, id: &str) -> Result<(), HubClientError> {
        let encoded = encode_path_segment(id.trim());
        let path = format!("/api/v1/hubnet/packages/{encoded}");
        let _: serde_json::Value = self
            .send_signed::<(), serde_json::Value>(Method::DELETE, &path, None, false)
            .await?;
        Ok(())
    }

    // ========================================================================
    // Billing & Entitlements (Personal SaaS Free-All / Subscription Switch)
    // ========================================================================

    /// Fetch public billing switch status (`free_all` vs `subscription`) and plan catalog.
    pub async fn billing_plans(&self) -> Result<BillingPlansResponse, HubClientError> {
        self.send_unsigned::<(), BillingPlansResponse>(
            Method::GET,
            "/api/v1/billing/plans",
            None,
            None,
        )
        .await
    }

    /// Fetch the Ed25519-signed entitlement snapshot for the current account/device.
    /// Sends both device signature and optional session bearer token so enrolled devices can
    /// refresh entitlements seamlessly even after session cookie rotation.
    pub async fn billing_entitlement(&self) -> Result<SignedEntitlementToken, HubClientError> {
        self.send_signed::<(), SignedEntitlementToken>(
            Method::GET,
            "/api/v1/billing/entitlement",
            None,
            true,
        )
        .await
    }

    /// Initiate a plan checkout / self-serve plan change on the Hub (requires account session).
    pub async fn billing_checkout(
        &self,
        req: &BillingCheckoutRequest,
    ) -> Result<BillingCheckoutResponse, HubClientError> {
        let token = self.session_token();
        self.send_unsigned(
            Method::POST,
            "/api/v1/billing/checkout",
            Some(req),
            token.as_deref(),
        )
        .await
    }

    /// Fetch the Hub-provisioned official AI gateway credentials (`astmora-router` URL,
    /// per-account API key, recommended model list, and Credits balance).
    pub async fn billing_gateway(&self) -> Result<BillingGatewayDto, HubClientError> {
        self.send_signed::<(), BillingGatewayDto>(
            Method::GET,
            "/api/v1/billing/gateway",
            None,
            true,
        )
        .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn debug_redacts_session_token_and_access_key() {
        let client = HubClient::new(
            Url::parse("https://hub.astmora.example").unwrap(),
            SecretKey::generate(),
        )
        .unwrap();
        client.set_session_token(Some("super-secret-session-token".into()));
        client.set_access_key(Some("super-secret-hub-key".into()));
        let rendered = format!("{client:?}");
        assert!(!rendered.contains("super-secret-session-token"));
        assert!(!rendered.contains("super-secret-hub-key"));
        assert!(rendered.contains("<redacted>"));
    }

    #[test]
    fn encode_path_segment_and_endpoint_url_preserve_base_path() {
        assert_eq!(encode_path_segment("abc-123_def.ghi~"), "abc-123_def.ghi~");
        assert_eq!(encode_path_segment(".."), "%2E%2E");
        assert_eq!(encode_path_segment("."), "%2E");
        assert_eq!(encode_path_segment("../admin?x=1#y"), "..%2Fadmin%3Fx%3D1%23y");

        let root_client = HubClient::new(
            Url::parse("https://hub.example.com").unwrap(),
            SecretKey::generate(),
        )
        .unwrap();
        assert_eq!(
            root_client.endpoint_url("/api/v1/nodes").unwrap().as_str(),
            "https://hub.example.com/api/v1/nodes"
        );

        let sub_no_slash = HubClient::new(
            Url::parse("https://proxy.example.com/astmora").unwrap(),
            SecretKey::generate(),
        )
        .unwrap();
        assert_eq!(
            sub_no_slash
                .endpoint_url("/api/v1/nodes?limit=10")
                .unwrap()
                .as_str(),
            "https://proxy.example.com/astmora/api/v1/nodes?limit=10"
        );

        let sub_with_slash = HubClient::new(
            Url::parse("https://proxy.example.com/astmora/").unwrap(),
            SecretKey::generate(),
        )
        .unwrap();
        assert_eq!(
            sub_with_slash
                .endpoint_url("/api/v1/events")
                .unwrap()
                .as_str(),
            "https://proxy.example.com/astmora/api/v1/events"
        );
    }
}
