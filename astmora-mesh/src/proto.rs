use std::{collections::BTreeMap, net::SocketAddr};

use base64::{engine::general_purpose::URL_SAFE_NO_PAD as B64_URL, Engine as _};
use iroh_base::{EndpointId, SecretKey, Signature};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use thiserror::Error;
use url::Url;

pub const HEADER_NODE_ID: &str = "x-astmora-node-id";
pub const HEADER_TIMESTAMP: &str = "x-astmora-timestamp";
pub const HEADER_NONCE: &str = "x-astmora-nonce";
pub const HEADER_SIGNATURE: &str = "x-astmora-signature";
pub const HEADER_HUB_KEY: &str = "x-astmora-hub-key";
pub const HEADER_FILE_META: &str = "x-astmora-file-meta";

pub const SCOPE_WORKBENCH: &str = "workbench";
pub const SCOPE_XFER: &str = "xfer";
pub const SCOPE_GROUP: &str = "group";
/// Remote catalog + API/ACP proxy only. Does not grant disk, shell, or workbench APIs.
pub const SCOPE_COMPUTE: &str = "compute";

pub const MESH_PAIR_SCHEME: &str = "astmora://mesh-pair?";

#[derive(Debug, Error)]
pub enum ProtoError {
    #[error("invalid node id: {0}")]
    InvalidNodeId(String),
    #[error("invalid signature encoding or length")]
    InvalidSignatureEncoding,
    #[error("signature verification failed")]
    SignatureVerificationFailed,
    #[error("invalid mesh pairing URI: {0}")]
    InvalidPairUri(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SignedRequestHeaders {
    pub node_id: String,
    pub timestamp: i64,
    pub nonce: String,
    pub signature: String,
}

/// Canonical signing payload:
/// `METHOD\nPATH_AND_QUERY\nTIMESTAMP\nNONCE\nHEX_LOWER(SHA256(BODY))`
pub fn canonical_signing_bytes(
    method: &str,
    path_and_query: &str,
    timestamp: i64,
    nonce: &str,
    body: &[u8],
) -> Vec<u8> {
    let mut hasher = Sha256::new();
    hasher.update(body);
    let body_hash = hex_lower(&hasher.finalize());
    format!(
        "{}\n{}\n{}\n{}\n{}",
        method.trim().to_ascii_uppercase(),
        path_and_query,
        timestamp,
        nonce,
        body_hash
    )
    .into_bytes()
}

pub fn hex_lower(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

pub fn sign_http_request(
    secret_key: &SecretKey,
    method: &str,
    path_and_query: &str,
    timestamp: i64,
    nonce: &str,
    body: &[u8],
) -> SignedRequestHeaders {
    let payload = canonical_signing_bytes(method, path_and_query, timestamp, nonce, body);
    let sig = secret_key.sign(&payload);
    SignedRequestHeaders {
        node_id: secret_key.public().to_string(),
        timestamp,
        nonce: nonce.to_owned(),
        signature: B64_URL.encode(sig.to_bytes()),
    }
}

pub fn verify_http_signature(
    node_id: &EndpointId,
    method: &str,
    path_and_query: &str,
    timestamp: i64,
    nonce: &str,
    body: &[u8],
    signature_b64: &str,
) -> Result<(), ProtoError> {
    let raw = B64_URL
        .decode(signature_b64.trim())
        .map_err(|_| ProtoError::InvalidSignatureEncoding)?;
    let sig_bytes: [u8; 64] = raw
        .try_into()
        .map_err(|_| ProtoError::InvalidSignatureEncoding)?;
    let signature = Signature::from_bytes(&sig_bytes);
    let payload = canonical_signing_bytes(method, path_and_query, timestamp, nonce, body);
    node_id
        .verify(&payload, &signature)
        .map_err(|_| ProtoError::SignatureVerificationFailed)
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MeshPairUri {
    pub hub_url: String,
    pub node_id: String,
    pub code: String,
    pub name: String,
}

impl MeshPairUri {
    pub fn to_uri(&self) -> Result<String, ProtoError> {
        let mut parsed =
            Url::parse(self.hub_url.trim()).map_err(|e| ProtoError::InvalidPairUri(e.to_string()))?;
        parsed.set_fragment(None);
        let node = self
            .node_id
            .trim()
            .parse::<EndpointId>()
            .map_err(|e| ProtoError::InvalidPairUri(e.to_string()))?;
        let code = self.code.trim();
        if code.is_empty() {
            return Err(ProtoError::InvalidPairUri("empty pairing code".into()));
        }
        let mut ser = url::form_urlencoded::Serializer::new(String::new());
        ser.append_pair("hub", parsed.as_str().trim_end_matches('/'));
        ser.append_pair("node", &node.to_string());
        ser.append_pair("code", code);
        if !self.name.trim().is_empty() {
            ser.append_pair("name", self.name.trim());
        }
        Ok(format!("{MESH_PAIR_SCHEME}{}", ser.finish()))
    }

    pub fn parse(raw: &str) -> Result<Self, ProtoError> {
        let trimmed = raw.trim();
        let query = trimmed
            .strip_prefix(MESH_PAIR_SCHEME)
            .ok_or_else(|| ProtoError::InvalidPairUri("must start with astmora://mesh-pair?".into()))?;
        let mut hub_url = String::new();
        let mut node_id = String::new();
        let mut code = String::new();
        let mut name = String::new();
        for (k, v) in url::form_urlencoded::parse(query.as_bytes()) {
            match k.as_ref() {
                "hub" => hub_url = v.trim().trim_end_matches('/').to_owned(),
                "node" => node_id = v.trim().to_owned(),
                "code" => code = v.trim().to_owned(),
                "name" => name = v.trim().to_owned(),
                _ => {}
            }
        }
        if hub_url.is_empty() || node_id.is_empty() || code.is_empty() {
            return Err(ProtoError::InvalidPairUri(
                "missing required parameters (hub / node / code)".into(),
            ));
        }
        Url::parse(&hub_url).map_err(|e| ProtoError::InvalidPairUri(e.to_string()))?;
        node_id
            .parse::<EndpointId>()
            .map_err(|e| ProtoError::InvalidPairUri(e.to_string()))?;
        if name.is_empty() {
            name = node_id.clone();
        }
        Ok(Self {
            hub_url,
            node_id,
            code,
            name,
        })
    }
}

// ============================================================================
// Hub HTTP API DTOs
// ============================================================================

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct HubInfoResponse {
    pub version: String,
    pub relay_url: String,
    pub addr_ttl_secs: i64,
    pub allow_register: bool,
    #[serde(default)]
    pub anonymous_enroll: bool,
    #[serde(default)]
    pub requires_hub_key: bool,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub blob_backend: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_file_bytes: Option<u64>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AuthRequest {
    pub handle: String,
    pub password: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AuthResponse {
    pub account_id: String,
    pub handle: String,
    pub session_token: String,
    pub expires_at: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceCapabilitiesDto {
    #[serde(default)]
    pub hands: bool,
    #[serde(default)]
    pub full_disk: bool,
    #[serde(default)]
    pub acp_agents: Vec<String>,
    #[serde(default)]
    pub extra: BTreeMap<String, serde_json::Value>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct RegisterDeviceRequest {
    pub name: String,
    #[serde(default)]
    pub legacy_device_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub machine_id: Option<String>,
    #[serde(default)]
    pub os: String,
    #[serde(default)]
    pub arch: String,
    #[serde(default)]
    pub app_version: String,
    #[serde(default)]
    pub capabilities: DeviceCapabilitiesDto,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DeviceView {
    pub node_id: String,
    pub account_id: String,
    pub name: String,
    #[serde(default)]
    pub legacy_device_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub machine_id: Option<String>,
    pub os: String,
    pub arch: String,
    pub app_version: String,
    pub capabilities: DeviceCapabilitiesDto,
    #[serde(default)]
    pub revoked_at: Option<String>,
    pub created_at: String,
    pub last_seen_at: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PeerRelation {
    #[serde(rename = "self")]
    SelfAccount,
    #[serde(rename = "peer")]
    PeerGrant,
    #[serde(rename = "group_peer")]
    GroupPeer,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct NodeSummary {
    pub node_id: String,
    pub account_id: String,
    pub name: String,
    #[serde(default)]
    pub os: String,
    #[serde(default)]
    pub arch: String,
    #[serde(default)]
    pub online: bool,
    pub last_seen_at: String,
    #[serde(default)]
    pub capabilities: DeviceCapabilitiesDto,
    pub relation: PeerRelation,
    #[serde(default)]
    pub scopes: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct NodeListResponse {
    pub nodes: Vec<NodeSummary>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct UpdateEndpointAddrRequest {
    pub relay_url: String,
    #[serde(default)]
    pub direct_addrs: Vec<SocketAddr>,
    #[serde(default)]
    pub capabilities: Option<DeviceCapabilitiesDto>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct NodeAddrResponse {
    pub node_id: String,
    pub relay_url: String,
    pub direct_addrs: Vec<SocketAddr>,
    pub updated_at: String,
    pub expires_at: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct PatchDeviceRequest {
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub capabilities: Option<DeviceCapabilitiesDto>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RevokeDeviceResponse {
    pub node_id: String,
    pub revoked_at: String,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PairInviteMode {
    #[default]
    PeerGrant,
    SameOwner,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct CreatePairInviteRequest {
    #[serde(default)]
    pub scopes: Vec<String>,
    #[serde(default)]
    pub ttl_secs: Option<u64>,
    #[serde(default)]
    pub mode: PairInviteMode,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CreatePairInviteResponse {
    pub code: String,
    pub expires_at: String,
    pub scopes: Vec<String>,
    pub pair_uri: String,
    #[serde(default)]
    pub mode: PairInviteMode,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RedeemPairInviteRequest {
    pub code: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PeerGrantView {
    pub id: String,
    pub owner_node_id: String,
    pub owner_account_id: String,
    pub peer_node_id: String,
    pub peer_account_id: String,
    pub scopes: Vec<String>,
    #[serde(default)]
    pub mode: PairInviteMode,
    pub created_at: String,
    #[serde(default)]
    pub revoked_at: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PeerGrantsResponse {
    pub grants: Vec<PeerGrantView>,
}

// ============================================================================
// Phase 2: Agent Collaboration Groups DTOs & Lightweight Bell Protocol
// ============================================================================

pub const EVENT_MESSAGE: &str = "message";
pub const EVENT_TASK_CREATE: &str = "task.create";
pub const EVENT_TASK_CLAIM: &str = "task.claim";
pub const EVENT_RESULT_SUBMIT: &str = "result.submit";
pub const EVENT_TASK_ACCEPT: &str = "task.accept";
pub const EVENT_TASK_REJECT: &str = "task.reject";
pub const EVENT_TASK_RECLAIM: &str = "task.reclaim";
pub const EVENT_ARTIFACT_PUSH: &str = "artifact.push";
pub const EVENT_APPROVAL_REQUEST: &str = "approval.request";
pub const EVENT_SUMMARY_CHECKPOINT: &str = "summary.checkpoint";
pub const EVENT_MEMBER_JOINED: &str = "member.joined";
pub const EVENT_MEMBER_REMOVED: &str = "member.removed";

fn default_true() -> bool {
    true
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GroupKind {
    #[default]
    MeshE2ee,
    LocalChat,
    StateMachine,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GroupVisibility {
    Public,
    #[default]
    InviteOnly,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GroupMemberRole {
    Owner,
    Admin,
    #[default]
    Member,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GroupSpeakPolicy {
    Free,
    #[default]
    MentionOnly,
    ReadOnly,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JoinRequestStatus {
    #[default]
    Pending,
    Approved,
    Rejected,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GroupTaskStatus {
    #[default]
    Open,
    Claimed,
    Submitted,
    Accepted,
    Rejected,
    Expired,
    Cancelled,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GroupMention {
    pub node_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArtifactRef {
    pub transfer_id: String,
    pub file_name: String,
    pub size_bytes: u64,
    pub sha256: String,
    pub holder_node_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inline_text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mime_type: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CreateGroupRequest {
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub visibility: GroupVisibility,
    #[serde(default = "default_true")]
    pub require_approval: bool,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct UpdateGroupRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub visibility: Option<GroupVisibility>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub require_approval: Option<bool>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct GroupView {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub group_kind: GroupKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state_machine_kind: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_agent_id: Option<String>,
    pub visibility: GroupVisibility,
    pub require_approval: bool,
    #[serde(default)]
    pub is_default: bool,
    pub owner_node_id: String,
    pub owner_account_id: String,
    pub member_count: u64,
    pub latest_seq: i64,
    pub last_summary_seq: i64,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct GroupListResponse {
    pub groups: Vec<GroupView>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct GroupMemberView {
    pub group_id: String,
    pub node_id: String,
    pub account_id: String,
    pub device_name: String,
    pub role: GroupMemberRole,
    pub speak_policy: GroupSpeakPolicy,
    #[serde(default)]
    pub capabilities: DeviceCapabilitiesDto,
    #[serde(default)]
    pub online: bool,
    pub joined_at: String,
    pub last_seen_at: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct GroupMembersResponse {
    pub members: Vec<GroupMemberView>,
}

/// An Agent belonging to a joined host (`(group_id, node_id, agent_id)` primary key).
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct GroupAgentView {
    pub group_id: String,
    pub node_id: String,
    pub agent_id: String,
    pub agent_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nickname: Option<String>,
    #[serde(default)]
    pub role: String,
    pub device_name: String,
    #[serde(default)]
    pub online: bool,
    pub added_by_node_id: String,
    pub created_at: String,
}

impl GroupAgentView {
    pub fn display_name(&self) -> &str {
        if let Some(nick) = self.nickname.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            return nick;
        }
        let name = self.agent_name.trim();
        if !name.is_empty() {
            return name;
        }
        &self.agent_id
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AddGroupAgentRequest {
    pub agent_id: String,
    #[serde(default)]
    pub agent_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nickname: Option<String>,
    #[serde(default)]
    pub role: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct UpdateGroupAgentRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nickname: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_name: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct GroupAgentsResponse {
    pub agents: Vec<GroupAgentView>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct JoinGroupRequestBody {
    #[serde(default)]
    pub message: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct JoinRequestView {
    pub id: String,
    pub group_id: String,
    pub node_id: String,
    pub account_id: String,
    pub device_name: String,
    #[serde(default)]
    pub message: String,
    pub status: JoinRequestStatus,
    pub created_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reviewed_by_node_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reviewed_at: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct JoinRequestListResponse {
    pub requests: Vec<JoinRequestView>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ReviewJoinRequestBody {
    pub approve: bool,
    #[serde(default)]
    pub role: Option<GroupMemberRole>,
    #[serde(default)]
    pub speak_policy: Option<GroupSpeakPolicy>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct UpdateGroupMemberBody {
    #[serde(default)]
    pub role: Option<GroupMemberRole>,
    #[serde(default)]
    pub speak_policy: Option<GroupSpeakPolicy>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PostGroupEventRequest {
    pub kind: String,
    #[serde(default)]
    pub task_id: Option<String>,
    #[serde(default)]
    pub body: String,
    #[serde(default)]
    pub payload: serde_json::Value,
    #[serde(default)]
    pub mentions: Vec<GroupMention>,
    #[serde(default)]
    pub artifact: Option<ArtifactRef>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct GroupEventView {
    pub group_id: String,
    pub seq: i64,
    pub kind: String,
    pub sender_node_id: String,
    pub sender_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_id: Option<String>,
    #[serde(default)]
    pub body: String,
    #[serde(default)]
    pub payload: serde_json::Value,
    #[serde(default)]
    pub mentions: Vec<GroupMention>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub artifact: Option<ArtifactRef>,
    pub created_at: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct GroupSummaryView {
    pub group_id: String,
    pub from_seq: i64,
    pub to_seq: i64,
    pub summary_text: String,
    pub author_node_id: String,
    pub created_at: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PostGroupSummaryRequest {
    pub from_seq: i64,
    pub to_seq: i64,
    pub summary_text: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PostGroupTypingRequest {
    pub agent_id: String,
    #[serde(default)]
    pub agent_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seq: Option<i64>,
    pub typing: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ttl_secs: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub search_count: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_count: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_tool: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_at: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GroupTypingState {
    pub group_id: String,
    pub node_id: String,
    pub agent_id: String,
    #[serde(default)]
    pub agent_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seq: Option<i64>,
    pub updated_at: String,
    pub expires_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub search_count: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_count: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_tool: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_at: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct GroupCatchupResponse {
    pub group_id: String,
    pub watermark_w: i64,
    pub summary_seq_s: i64,
    pub latest_seq_l: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<GroupSummaryView>,
    #[serde(default)]
    pub rule_digest: String,
    #[serde(default)]
    pub events: Vec<GroupEventView>,
    #[serde(default)]
    pub mention_events: Vec<GroupEventView>,
    #[serde(default)]
    pub has_more: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub typing_agents: Vec<GroupTypingState>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CreateGroupTaskRequest {
    pub title: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub required_capability: Option<String>,
    #[serde(default)]
    pub target_node_id: Option<String>,
    #[serde(default)]
    pub claim_ttl_secs: Option<i64>,
    #[serde(default)]
    pub mentions: Vec<GroupMention>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct ClaimGroupTaskRequest {
    #[serde(default)]
    pub lease_secs: Option<i64>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SubmitGroupTaskResultRequest {
    pub summary: String,
    #[serde(default)]
    pub output: serde_json::Value,
    #[serde(default)]
    pub artifact: Option<ArtifactRef>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ReviewGroupTaskRequest {
    pub accept: bool,
    #[serde(default)]
    pub note: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct GroupTaskView {
    pub id: String,
    pub group_id: String,
    pub title: String,
    #[serde(default)]
    pub description: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub required_capability: Option<String>,
    pub creator_node_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_node_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub assignee_node_id: Option<String>,
    pub status: GroupTaskStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub claim_expires_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result_summary: Option<String>,
    #[serde(default)]
    pub result_output: serde_json::Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub artifact: Option<ArtifactRef>,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct GroupTaskListResponse {
    pub tasks: Vec<GroupTaskView>,
}

/// Lightweight real-time bell frame sent over Hub `WS /api/v1/events`.
/// Intentionally carries ZERO message/task body text to avoid chat flood amplification.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum HubBellEvent {
    MentionBell {
        group_id: String,
        seq: i64,
        mentioned_node_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        mentioned_agent: Option<String>,
    },
    GroupActivity {
        group_id: String,
        seq: i64,
        kind: String,
    },
    AgentTyping {
        group_id: String,
        node_id: String,
        agent_id: String,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        agent_name: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        seq: Option<i64>,
        typing: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        expires_at: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        search_count: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tool_count: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        active_tool: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        started_at: Option<String>,
    },
    DeviceRevoked {
        node_id: String,
    },
    Ping,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct UploadGroupFileMeta {
    #[serde(default)]
    pub file_name: String,
    #[serde(default)]
    pub mime_type: String,
    #[serde(default)]
    pub meta: serde_json::Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message_seq: Option<i64>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct GroupFileView {
    pub id: String,
    pub group_id: String,
    pub uploader_node_id: String,
    #[serde(default)]
    pub uploader_name: String,
    #[serde(default)]
    pub file_name: String,
    #[serde(default)]
    pub mime_type: String,
    pub size_bytes: u64,
    pub sha256: String,
    #[serde(default)]
    pub meta: serde_json::Value,
    #[serde(default)]
    pub storage_backend: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message_seq: Option<i64>,
    pub created_at: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct GroupFilesResponse {
    pub group_id: String,
    #[serde(default)]
    pub storage_backend: String,
    pub files: Vec<GroupFileView>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sign_and_verify_detects_tampering() {
        let sk = SecretKey::generate();
        let node_id = sk.public();
        let body = br#"{"hello":"world"}"#;
        let signed = sign_http_request(&sk, "POST", "/api/v1/nodes/self/addr?v=1", 1700000000, "nonce-1", body);

        assert_eq!(signed.node_id, node_id.to_string());
        verify_http_signature(
            &node_id,
            "POST",
            "/api/v1/nodes/self/addr?v=1",
            1700000000,
            "nonce-1",
            body,
            &signed.signature,
        )
        .unwrap();

        assert!(verify_http_signature(
            &node_id,
            "POST",
            "/api/v1/nodes/self/addr?v=1",
            1700000000,
            "nonce-1",
            br#"{"hello":"tampered"}"#,
            &signed.signature,
        )
        .is_err());

        assert!(verify_http_signature(
            &node_id,
            "PUT",
            "/api/v1/nodes/self/addr?v=1",
            1700000000,
            "nonce-1",
            body,
            &signed.signature,
        )
        .is_err());
    }

    #[test]
    fn mesh_pair_uri_roundtrip() {
        let sk = SecretKey::generate();
        let uri_obj = MeshPairUri {
            hub_url: "https://hub.astmora.example:8443/".into(),
            node_id: sk.public().to_string(),
            code: "abc-123".into(),
            name: "Studio Mac".into(),
        };
        let encoded = uri_obj.to_uri().unwrap();
        assert!(encoded.starts_with(MESH_PAIR_SCHEME));
        let parsed = MeshPairUri::parse(&encoded).unwrap();
        assert_eq!(parsed.hub_url, "https://hub.astmora.example:8443");
        assert_eq!(parsed.node_id, sk.public().to_string());
        assert_eq!(parsed.code, "abc-123");
        assert_eq!(parsed.name, "Studio Mac");

        assert!(MeshPairUri::parse("astmora://pair?id=1").is_err());
    }

    #[test]
    fn group_typing_proto_roundtrip_and_backcompat() {
        let req = PostGroupTypingRequest {
            agent_id: "nabe-analyst".into(),
            agent_name: "纳贝数据查询专家".into(),
            seq: Some(49),
            typing: true,
            ttl_secs: Some(60),
            search_count: Some(3),
            tool_count: Some(5),
            active_tool: Some("read_file".into()),
            started_at: Some("2026-12-07T08:59:00Z".into()),
        };
        let req_json = serde_json::to_string(&req).unwrap();
        let decoded_req: PostGroupTypingRequest = serde_json::from_str(&req_json).unwrap();
        assert_eq!(decoded_req, req);

        let bell = HubBellEvent::AgentTyping {
            group_id: "grp_123".into(),
            node_id: "node_b".into(),
            agent_id: "nabe-analyst".into(),
            agent_name: "纳贝数据查询专家".into(),
            seq: Some(49),
            typing: true,
            expires_at: Some("2026-12-07T09:00:00Z".into()),
            search_count: Some(3),
            tool_count: Some(5),
            active_tool: Some("read_file".into()),
            started_at: Some("2026-12-07T08:59:00Z".into()),
        };
        let bell_json = serde_json::to_string(&bell).unwrap();
        let decoded_bell: HubBellEvent = serde_json::from_str(&bell_json).unwrap();
        assert_eq!(decoded_bell, bell);

        // Older peers/Hubs omit live activity fields.
        let legacy_bell = r#"{
            "type": "agent_typing",
            "group_id": "grp_123",
            "node_id": "node_b",
            "agent_id": "nabe-analyst",
            "typing": true
        }"#;
        let parsed_bell: HubBellEvent = serde_json::from_str(legacy_bell).unwrap();
        assert!(matches!(
            parsed_bell,
            HubBellEvent::AgentTyping {
                search_count: None,
                tool_count: None,
                active_tool: None,
                started_at: None,
                ..
            }
        ));

        // Older Hubs omit `typing_agents` in catchup responses.
        let legacy_catchup = r#"{
            "group_id": "grp_123",
            "watermark_w": 0,
            "summary_seq_s": 0,
            "latest_seq_l": 10,
            "events": [],
            "mention_events": [],
            "has_more": false
        }"#;
        let parsed: GroupCatchupResponse = serde_json::from_str(legacy_catchup).unwrap();
        assert!(parsed.typing_agents.is_empty());
    }
}
