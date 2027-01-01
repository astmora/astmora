pub mod sqlite;
mod sqlite_admin;
mod sqlite_billing;
mod sqlite_domain_routes;
mod sqlite_groups;
mod sqlite_mesh_groups;

pub use sqlite_admin::{
    AdminAccountView, AdminAuditLogView, AdminControlSessionView, AdminDeviceGroupRef,
    AdminDeviceView, AdminOverviewStats, AdminRelayView,
};
pub use sqlite_mesh_groups::{RedeemControlInviteStoreResult, RefreshControlInviteStoreResult};

use astmora_mesh::proto::{
    AccountSubscriptionDto, AccountUsageSummaryDto, AddGroupAgentRequest,
    AdminAdjustCreditsRequest, AdminCreateMeshGroupRequest, AdminSetAccountSubscriptionRequest,
    AdminUpdateBillingConfigRequest, AdminUpsertPlanRequest, BillingPlanDto, BillingPublicInfo,
    ControlInviteKind, ControlInvitesResponse, ControlSessionView, CreateDomainRouteRequest,
    CreateGroupRequest, CreateGroupTaskRequest, CreateMeshGroupInviteRequest,
    CreateMeshGroupRequest, CreditLedgerEntryDto, DeviceCapabilitiesDto, DomainRouteView,
    GroupAgentView, GroupCatchupResponse, GroupEventView, GroupMemberView, GroupSummaryView,
    GroupTaskView, GroupView, HubNetConfig, JoinRequestView, MeshGroupInviteView,
    MeshGroupMemberView,
    MeshGroupRole, MeshGroupView, PairInviteMode, PostGroupEventRequest, PostGroupSummaryRequest,
    PublishRelayRequest, RelayEndpointView, ReviewGroupTaskRequest, ReviewJoinRequestBody,
    SubmitGroupTaskResultRequest, UpdateDomainRouteRequest, UpdateGroupAgentRequest,
    UpdateGroupMemberBody, UpdateGroupRequest, UpdateMeshGroupRequest,
};
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use thiserror::Error;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AdminCredentialsRecord {
    pub username: String,
    pub password_hash: String,
    pub is_default_password: bool,
    pub token_epoch: u64,
    pub updated_at: String,
}

#[derive(Debug, Error)]
pub enum StoreError {
    #[error("not found: {0}")]
    NotFound(String),
    #[error("conflict: {0}")]
    Conflict(String),
    #[error("forbidden: {0}")]
    Forbidden(String),
    #[error("invalid input: {0}")]
    InvalidInput(String),
    #[error("storage error: {0}")]
    Storage(String),
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AccountRecord {
    pub id: String,
    pub handle: String,
    pub password_hash: String,
    pub auth_kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub email: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub email_verified_at: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub avatar_url: Option<String>,
    pub created_at: DateTime<Utc>,
    pub disabled_at: Option<DateTime<Utc>>,
}

#[derive(Clone, Debug)]
pub struct CreateAccountProfileInput {
    pub id: String,
    pub handle: Option<String>,
    pub password_hash: String,
    pub email: Option<String>,
    pub email_verified: bool,
    pub display_name: Option<String>,
    pub avatar_url: Option<String>,
}

#[derive(Clone, Debug)]
pub struct OAuthUpsertAccountInput {
    pub provider: String,
    pub provider_user_id: String,
    pub email: Option<String>,
    pub email_verified: bool,
    pub preferred_handle: Option<String>,
    pub display_name: Option<String>,
    pub avatar_url: Option<String>,
    pub allow_register: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DeviceRecord {
    pub node_id: String,
    pub account_id: String,
    pub name: String,
    pub mesh_ip: Option<String>,
    pub mesh_domain: Option<String>,
    pub legacy_device_id: Option<String>,
    pub machine_id: Option<String>,
    pub os: String,
    pub arch: String,
    pub app_version: String,
    pub capabilities: DeviceCapabilitiesDto,
    pub revoked_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
    pub last_seen_at: DateTime<Utc>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DeviceEndpointRecord {
    pub node_id: String,
    pub relay_url: String,
    pub direct_addrs: Vec<std::net::SocketAddr>,
    pub updated_at: DateTime<Utc>,
    pub expires_at: DateTime<Utc>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct UpsertDeviceInput {
    pub node_id: String,
    pub account_id: String,
    pub name: String,
    pub legacy_device_id: Option<String>,
    pub machine_id: Option<String>,
    pub os: String,
    pub arch: String,
    pub app_version: String,
    pub capabilities: DeviceCapabilitiesDto,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct EnrollDeviceInput {
    pub node_id: String,
    pub name: String,
    pub legacy_device_id: Option<String>,
    pub machine_id: Option<String>,
    pub os: String,
    pub arch: String,
    pub app_version: String,
    pub capabilities: DeviceCapabilitiesDto,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PeerGrantRecord {
    pub id: String,
    pub owner_node_id: String,
    pub owner_account_id: String,
    pub peer_node_id: String,
    pub peer_account_id: String,
    pub scopes: Vec<String>,
    pub mode: PairInviteMode,
    pub created_at: DateTime<Utc>,
    pub revoked_at: Option<DateTime<Utc>>,
}

#[derive(Clone, Debug)]
pub struct SubmitHubStorePackageInput {
    pub app_id: String,
    pub version: String,
    pub owner_account_id: String,
    pub host_node_id: Option<String>,
    pub name: String,
    pub description: String,
    pub category: String,
    pub icon: String,
    pub tags: Vec<String>,
    pub runtime_kind: String,
    pub has_native_ui: bool,
    pub permissions: astmora_mesh::proto::HubStorePackagePermissions,
    pub min_core_version: Option<String>,
    pub package_sha256: String,
    pub package_size_bytes: i64,
    pub file_rel_path: String,
    pub changelog: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct NodeWithStatus {
    pub device: DeviceRecord,
    pub online: bool,
    pub direct_addrs: Vec<std::net::SocketAddr>,
    pub relay_url: Option<String>,
}

/// Persisted Hub <-> `astmora-router` gateway settings (embedded in-process by default,
/// with optional external standalone Router bridge mode).
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct GatewayBridgeConfig {
    /// `"embedded"` (default: in-process `astmora-router` on Hub's own HTTP port)
    /// or `"external"` (remote standalone `astmora-router` over HTTP).
    #[serde(default)]
    pub mode: String,
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub router_url: String,
    #[serde(default)]
    pub router_public_url: String,
    #[serde(default)]
    pub router_admin_token: String,
    #[serde(default)]
    pub internal_token: String,
    #[serde(default)]
    pub default_model: String,
    #[serde(default)]
    pub models: Vec<String>,
}

impl GatewayBridgeConfig {
    /// Effective gateway execution mode: `"external"` when explicitly set or when legacy
    /// external Router URL + admin token were configured without a mode field; otherwise `"embedded"`.
    pub fn effective_mode(&self) -> &'static str {
        let m = self.mode.trim().to_ascii_lowercase();
        if m == "external" {
            return "external";
        }
        if m == "embedded" {
            return "embedded";
        }
        if !self.router_url.trim().is_empty() && !self.router_admin_token.trim().is_empty() {
            "external"
        } else {
            "embedded"
        }
    }

    pub fn is_external(&self) -> bool {
        self.effective_mode() == "external"
    }

    pub fn is_active(&self) -> bool {
        if self.is_external() {
            self.enabled
                && !self.router_url.trim().is_empty()
                && !self.router_admin_token.trim().is_empty()
        } else {
            self.enabled
        }
    }
}

/// Cached Hub-provisioned `astmora-router` API key bound to a single Hub account.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct AccountGatewayKeyRecord {
    pub account_id: String,
    pub router_key_id: i64,
    pub api_key: String,
    pub key_prefix: String,
    pub depleted: bool,
    pub updated_at: String,
}

#[async_trait]
pub trait HubStore: Send + Sync {
    async fn create_account(
        &self,
        id: &str,
        handle: &str,
        password_hash: &str,
    ) -> Result<AccountRecord, StoreError>;

    async fn create_account_with_profile(
        &self,
        input: CreateAccountProfileInput,
    ) -> Result<AccountRecord, StoreError>;

    async fn get_account_by_handle(&self, handle: &str) -> Result<Option<AccountRecord>, StoreError>;

    async fn get_account_by_email(&self, email: &str) -> Result<Option<AccountRecord>, StoreError>;

    async fn get_account_by_handle_or_email(
        &self,
        identifier: &str,
    ) -> Result<Option<AccountRecord>, StoreError>;

    async fn get_account_by_id(&self, id: &str) -> Result<Option<AccountRecord>, StoreError>;

    /// Creates a new email verification code. Returns `Ok(Some(retry_after_secs))` if the email
    /// is still within cooldown, or `Ok(None)` when the code was stored successfully.
    async fn create_email_verification_code(
        &self,
        email: &str,
        purpose: &str,
        code_hash: &str,
        now: DateTime<Utc>,
        expires_at: DateTime<Utc>,
        cooldown_secs: u64,
    ) -> Result<Option<u64>, StoreError>;

    /// Verifies and consumes the latest active verification code for `email`.
    async fn verify_and_consume_email_code(
        &self,
        email: &str,
        purpose: Option<&str>,
        code_hash: &str,
        now: DateTime<Utc>,
        max_attempts: u32,
    ) -> Result<bool, StoreError>;

    async fn find_or_create_email_account(
        &self,
        email: &str,
        preferred_handle: Option<String>,
        password_hash: Option<String>,
        allow_register: bool,
    ) -> Result<AccountRecord, StoreError>;

    async fn find_or_create_oauth_account(
        &self,
        input: OAuthUpsertAccountInput,
    ) -> Result<AccountRecord, StoreError>;

    async fn create_session(
        &self,
        token_hash: &str,
        account_id: &str,
        expires_at: DateTime<Utc>,
    ) -> Result<(), StoreError>;

    async fn get_account_by_session(
        &self,
        token_hash: &str,
        now: DateTime<Utc>,
    ) -> Result<Option<AccountRecord>, StoreError>;

    async fn delete_session(&self, token_hash: &str) -> Result<(), StoreError>;

    async fn upsert_device(&self, input: UpsertDeviceInput) -> Result<DeviceRecord, StoreError>;

    async fn enroll_anonymous_device(
        &self,
        input: EnrollDeviceInput,
    ) -> Result<DeviceRecord, StoreError>;

    async fn get_device(&self, node_id: &str) -> Result<Option<DeviceRecord>, StoreError>;

    async fn is_device_active(&self, node_id: &str) -> Result<bool, StoreError>;

    async fn is_account_disabled(&self, account_id: &str) -> Result<bool, StoreError>;

    async fn list_account_nodes(
        &self,
        account_id: &str,
        now: DateTime<Utc>,
    ) -> Result<Vec<NodeWithStatus>, StoreError>;

    async fn update_device_metadata(
        &self,
        node_id: &str,
        name: Option<String>,
        capabilities: Option<DeviceCapabilitiesDto>,
    ) -> Result<DeviceRecord, StoreError>;

    async fn revoke_device(
        &self,
        node_id: &str,
        actor_node_id: Option<&str>,
    ) -> Result<DateTime<Utc>, StoreError>;

    async fn set_device_mesh_ip(
        &self,
        node_id: &str,
        raw_mesh_ip: &str,
        swap: bool,
        owner_account_id: Option<&str>,
    ) -> Result<(DeviceRecord, Option<DeviceRecord>), StoreError>;

    async fn compact_mesh_ips(
        &self,
        account_id: Option<&str>,
    ) -> Result<Vec<astmora_mesh::proto::CompactMeshIpChange>, StoreError>;

    async fn set_device_mesh_domain(
        &self,
        node_id: &str,
        raw_domain: Option<&str>,
        owner_account_id: Option<&str>,
        allow_reserved: bool,
    ) -> Result<DeviceRecord, StoreError>;

    async fn get_hubnet_config(
        &self,
        fallback: &HubNetConfig,
    ) -> Result<HubNetConfig, StoreError>;

    async fn save_hubnet_config(
        &self,
        cfg: &HubNetConfig,
        now: DateTime<Utc>,
    ) -> Result<HubNetConfig, StoreError>;

    async fn resolve_hubnet_device(
        &self,
        domain: Option<&str>,
        mesh_ip: Option<&str>,
        node_id: Option<&str>,
        now: DateTime<Utc>,
    ) -> Result<Option<NodeWithStatus>, StoreError>;

    async fn submit_hub_market_app(
        &self,
        owner_account_id: &str,
        host_node_id: &str,
        req: &astmora_mesh::proto::SubmitHubMarketAppRequest,
        hubnet_suffix: &str,
        now: DateTime<Utc>,
    ) -> Result<astmora_mesh::proto::HubMarketAppView, StoreError>;

    async fn list_hub_market_apps(
        &self,
        viewer_account_id: Option<&str>,
        include_all_statuses: bool,
        status_filter: Option<&str>,
        hubnet_suffix: &str,
        now: DateTime<Utc>,
    ) -> Result<Vec<astmora_mesh::proto::HubMarketAppView>, StoreError>;

    async fn review_hub_market_app(
        &self,
        app_id: &str,
        status: &str,
        review_note: Option<&str>,
        hubnet_suffix: &str,
        now: DateTime<Utc>,
    ) -> Result<astmora_mesh::proto::HubMarketAppView, StoreError>;

    async fn delete_hub_market_app(
        &self,
        app_id: &str,
        owner_account_id: Option<&str>,
    ) -> Result<(), StoreError>;

    async fn submit_hub_store_package(
        &self,
        input: SubmitHubStorePackageInput,
        now: DateTime<Utc>,
    ) -> Result<(astmora_mesh::proto::HubStorePackageView, Option<String>), StoreError>;

    async fn list_hub_store_packages(
        &self,
        viewer_account_id: Option<&str>,
        include_all_statuses: bool,
        status_filter: Option<&str>,
    ) -> Result<Vec<astmora_mesh::proto::HubStorePackageView>, StoreError>;

    async fn get_hub_store_package_for_download(
        &self,
        app_id: &str,
        version: &str,
    ) -> Result<Option<(astmora_mesh::proto::HubStorePackageView, String)>, StoreError>;

    async fn get_hub_store_package_by_id(
        &self,
        id: &str,
    ) -> Result<Option<(astmora_mesh::proto::HubStorePackageView, String)>, StoreError>;

    async fn review_hub_store_package(
        &self,
        id: &str,
        status: &str,
        review_note: Option<&str>,
        now: DateTime<Utc>,
    ) -> Result<astmora_mesh::proto::HubStorePackageView, StoreError>;

    async fn delete_hub_store_package(
        &self,
        id: &str,
        owner_account_id: Option<&str>,
    ) -> Result<String, StoreError>;

    async fn upsert_device_endpoint(
        &self,
        node_id: &str,
        relay_url: &str,
        direct_addrs: &[std::net::SocketAddr],
        capabilities: Option<&DeviceCapabilitiesDto>,
        expires_at: DateTime<Utc>,
    ) -> Result<DeviceEndpointRecord, StoreError>;

    async fn get_device_endpoint(
        &self,
        node_id: &str,
        now: DateTime<Utc>,
    ) -> Result<Option<DeviceEndpointRecord>, StoreError>;

    async fn create_pair_invite(
        &self,
        code_hash: &str,
        issuer_node_id: &str,
        issuer_account_id: &str,
        scopes: &[String],
        mode: PairInviteMode,
        expires_at: DateTime<Utc>,
    ) -> Result<(), StoreError>;

    async fn redeem_pair_invite(
        &self,
        code_hash: &str,
        redeemer_node_id: &str,
        now: DateTime<Utc>,
    ) -> Result<PeerGrantRecord, StoreError>;

    async fn list_grants_for_node(&self, node_id: &str) -> Result<Vec<PeerGrantRecord>, StoreError>;

    async fn has_active_grant(
        &self,
        node_a: &str,
        node_b: &str,
    ) -> Result<bool, StoreError>;

    async fn revoke_grant(
        &self,
        grant_id: &str,
        actor_node_id: &str,
        actor_account_id: &str,
    ) -> Result<(), StoreError>;

    async fn write_audit_log(
        &self,
        actor_node_id: Option<&str>,
        action: &str,
        target: &str,
        detail: serde_json::Value,
    ) -> Result<(), StoreError>;

    // ------------------------------------------------------------------------
    // Phase 2: Agent Collaboration Groups
    // ------------------------------------------------------------------------

    async fn shares_active_group(&self, node_a: &str, node_b: &str) -> Result<bool, StoreError>;

    async fn list_group_peer_nodes(
        &self,
        node_id: &str,
        now: DateTime<Utc>,
    ) -> Result<Vec<NodeWithStatus>, StoreError>;

    async fn list_active_group_member_ids(&self, group_id: &str) -> Result<Vec<String>, StoreError>;

    async fn create_group(
        &self,
        owner: &DeviceRecord,
        req: &CreateGroupRequest,
    ) -> Result<GroupView, StoreError>;

    async fn list_groups(
        &self,
        requester_node_id: &str,
        public_only: bool,
    ) -> Result<Vec<GroupView>, StoreError>;

    async fn get_group(&self, group_id: &str) -> Result<Option<GroupView>, StoreError>;

    async fn update_group(
        &self,
        group_id: &str,
        actor_node_id: &str,
        req: &UpdateGroupRequest,
        now: DateTime<Utc>,
    ) -> Result<GroupView, StoreError>;

    /// Marks or unmarks a public no-approval group as a platform default group.
    /// When enabled, all currently active non-opted-out devices are automatically enrolled.
    async fn set_group_default(
        &self,
        group_id: &str,
        is_default: bool,
        now: DateTime<Utc>,
    ) -> Result<GroupView, StoreError>;

    /// Deletes the group and all associated records (owner only).
    /// Returns `(deleted_blob_keys_with_backends, former_member_node_ids)`.
    async fn delete_group(
        &self,
        group_id: &str,
        actor_node_id: &str,
        now: DateTime<Utc>,
    ) -> Result<(Vec<(String, String)>, Vec<String>), StoreError>;

    async fn get_group_member(
        &self,
        group_id: &str,
        node_id: &str,
        now: DateTime<Utc>,
    ) -> Result<Option<GroupMemberView>, StoreError>;

    async fn list_group_members(
        &self,
        group_id: &str,
        now: DateTime<Utc>,
    ) -> Result<Vec<GroupMemberView>, StoreError>;

    async fn update_group_member(
        &self,
        group_id: &str,
        target_node_id: &str,
        actor_node_id: &str,
        body: &UpdateGroupMemberBody,
        now: DateTime<Utc>,
    ) -> Result<GroupMemberView, StoreError>;

    async fn remove_group_member(
        &self,
        group_id: &str,
        target_node_id: &str,
        actor_node_id: &str,
    ) -> Result<(), StoreError>;

    async fn list_group_agents(
        &self,
        group_id: &str,
        now: DateTime<Utc>,
    ) -> Result<Vec<GroupAgentView>, StoreError>;

    async fn add_group_agent(
        &self,
        group_id: &str,
        host: &DeviceRecord,
        req: &AddGroupAgentRequest,
        now: DateTime<Utc>,
    ) -> Result<GroupAgentView, StoreError>;

    async fn update_group_agent(
        &self,
        group_id: &str,
        target_node_id: &str,
        agent_id: &str,
        actor_node_id: &str,
        req: &UpdateGroupAgentRequest,
        now: DateTime<Utc>,
    ) -> Result<GroupAgentView, StoreError>;

    async fn remove_group_agent(
        &self,
        group_id: &str,
        target_node_id: &str,
        agent_id: &str,
        actor_node_id: &str,
        now: DateTime<Utc>,
    ) -> Result<(), StoreError>;

    async fn insert_group_file(
        &self,
        group_id: &str,
        uploader: &DeviceRecord,
        file_id: &str,
        file_name: &str,
        mime_type: &str,
        size_bytes: u64,
        sha256: &str,
        meta: &serde_json::Value,
        storage_backend: &str,
        storage_key: &str,
        message_seq: Option<i64>,
        now: DateTime<Utc>,
    ) -> Result<astmora_mesh::proto::GroupFileView, StoreError>;

    async fn list_group_files(
        &self,
        group_id: &str,
        limit: u32,
    ) -> Result<Vec<astmora_mesh::proto::GroupFileView>, StoreError>;

    async fn get_group_file(
        &self,
        group_id: &str,
        file_id: &str,
    ) -> Result<Option<(astmora_mesh::proto::GroupFileView, String)>, StoreError>;

    async fn delete_group_file(
        &self,
        group_id: &str,
        file_id: &str,
        actor_node_id: &str,
        now: DateTime<Utc>,
    ) -> Result<(astmora_mesh::proto::GroupFileView, String), StoreError>;

    async fn create_join_request(
        &self,
        group_id: &str,
        requester: &DeviceRecord,
        message: &str,
    ) -> Result<JoinRequestView, StoreError>;

    async fn list_join_requests(&self, group_id: &str) -> Result<Vec<JoinRequestView>, StoreError>;

    async fn review_join_request(
        &self,
        group_id: &str,
        request_id: &str,
        reviewer_node_id: &str,
        body: &ReviewJoinRequestBody,
    ) -> Result<JoinRequestView, StoreError>;

    async fn append_group_event(
        &self,
        group_id: &str,
        sender: &DeviceRecord,
        req: &PostGroupEventRequest,
    ) -> Result<GroupEventView, StoreError>;

    async fn pull_group_catchup(
        &self,
        group_id: &str,
        requester_node_id: &str,
        after_seq: i64,
        before_seq: Option<i64>,
        limit: u32,
        now: DateTime<Utc>,
    ) -> Result<GroupCatchupResponse, StoreError>;

    async fn write_group_summary(
        &self,
        group_id: &str,
        author: &DeviceRecord,
        req: &PostGroupSummaryRequest,
    ) -> Result<GroupSummaryView, StoreError>;

    async fn reclaim_expired_tasks(
        &self,
        group_id: &str,
        now: DateTime<Utc>,
    ) -> Result<Vec<GroupTaskView>, StoreError>;

    async fn list_group_tasks(
        &self,
        group_id: &str,
        now: DateTime<Utc>,
    ) -> Result<Vec<GroupTaskView>, StoreError>;

    async fn create_group_task(
        &self,
        group_id: &str,
        creator: &DeviceRecord,
        req: &CreateGroupTaskRequest,
    ) -> Result<(GroupTaskView, GroupEventView), StoreError>;

    async fn claim_group_task(
        &self,
        group_id: &str,
        task_id: &str,
        claimer: &DeviceRecord,
        lease_secs: Option<i64>,
    ) -> Result<(GroupTaskView, GroupEventView), StoreError>;

    async fn submit_group_task(
        &self,
        group_id: &str,
        task_id: &str,
        submitter: &DeviceRecord,
        req: &SubmitGroupTaskResultRequest,
    ) -> Result<(GroupTaskView, GroupEventView), StoreError>;

    async fn review_group_task(
        &self,
        group_id: &str,
        task_id: &str,
        reviewer: &DeviceRecord,
        req: &ReviewGroupTaskRequest,
    ) -> Result<(GroupTaskView, GroupEventView), StoreError>;

    // ------------------------------------------------------------------------
    // Device Mesh Groups & Optional Account Binding
    // ------------------------------------------------------------------------

    /// Unbinds a device from its password account, assigning it a fresh isolated
    /// `device_key` anonymous account and removing it from the previous account's
    /// default personal mesh group (while keeping custom mesh groups).
    /// Returns `(updated_device, former_account_peer_node_ids)`.
    async fn unbind_device_from_account(
        &self,
        node_id: &str,
    ) -> Result<(DeviceRecord, Vec<String>), StoreError>;

    async fn shares_active_mesh_group(&self, node_a: &str, node_b: &str) -> Result<bool, StoreError>;

    async fn list_mesh_group_peer_nodes(
        &self,
        node_id: &str,
        now: DateTime<Utc>,
    ) -> Result<Vec<(NodeWithStatus, Vec<String>)>, StoreError>;

    async fn create_mesh_group(
        &self,
        owner: &DeviceRecord,
        req: &CreateMeshGroupRequest,
    ) -> Result<MeshGroupView, StoreError>;

    async fn list_mesh_groups_for_node(
        &self,
        requester: &DeviceRecord,
        now: DateTime<Utc>,
    ) -> Result<Vec<MeshGroupView>, StoreError>;

    async fn get_mesh_group(
        &self,
        group_id: &str,
        requester: &DeviceRecord,
        now: DateTime<Utc>,
    ) -> Result<Option<MeshGroupView>, StoreError>;

    async fn update_mesh_group(
        &self,
        group_id: &str,
        actor: &DeviceRecord,
        req: &UpdateMeshGroupRequest,
        now: DateTime<Utc>,
    ) -> Result<(MeshGroupView, Vec<String>), StoreError>;

    async fn delete_mesh_group(
        &self,
        group_id: &str,
        actor: &DeviceRecord,
        now: DateTime<Utc>,
    ) -> Result<Vec<String>, StoreError>;

    async fn create_mesh_group_invite(
        &self,
        group_id: &str,
        actor: &DeviceRecord,
        req: &CreateMeshGroupInviteRequest,
        now: DateTime<Utc>,
    ) -> Result<MeshGroupInviteView, StoreError>;

    async fn revoke_mesh_group_invite(
        &self,
        group_id: &str,
        invite_id: &str,
        actor: &DeviceRecord,
        now: DateTime<Utc>,
    ) -> Result<(), StoreError>;

    async fn join_mesh_group_by_code(
        &self,
        code: &str,
        joiner: &DeviceRecord,
        now: DateTime<Utc>,
    ) -> Result<(MeshGroupView, Vec<String>), StoreError>;

    async fn update_mesh_group_member(
        &self,
        group_id: &str,
        target_node_id: &str,
        actor: &DeviceRecord,
        new_role: MeshGroupRole,
        now: DateTime<Utc>,
    ) -> Result<(MeshGroupMemberView, Vec<String>), StoreError>;

    async fn remove_mesh_group_member(
        &self,
        group_id: &str,
        target_node_id: &str,
        actor: &DeviceRecord,
        now: DateTime<Utc>,
    ) -> Result<Vec<String>, StoreError>;

    // Admin (Hub-key) server-managed mesh group endpoints
    async fn admin_list_mesh_groups(
        &self,
        now: DateTime<Utc>,
    ) -> Result<Vec<MeshGroupView>, StoreError>;

    async fn admin_create_mesh_group(
        &self,
        req: &AdminCreateMeshGroupRequest,
        now: DateTime<Utc>,
    ) -> Result<MeshGroupView, StoreError>;

    async fn ensure_bootstrap_mesh_group(
        &self,
        name: &str,
        fixed_code: &str,
        now: DateTime<Utc>,
    ) -> Result<MeshGroupView, StoreError>;

    async fn admin_add_mesh_group_member(
        &self,
        group_id: &str,
        node_id: &str,
        role: MeshGroupRole,
        now: DateTime<Utc>,
    ) -> Result<(MeshGroupView, Vec<String>), StoreError>;

    async fn admin_remove_mesh_group_member(
        &self,
        group_id: &str,
        node_id: &str,
        now: DateTime<Utc>,
    ) -> Result<Vec<String>, StoreError>;

    async fn admin_delete_mesh_group(
        &self,
        group_id: &str,
        now: DateTime<Utc>,
    ) -> Result<Vec<String>, StoreError>;

    // ------------------------------------------------------------------------
    // Standalone Remote Control Invites & Sessions (Zero Mesh Discovery)
    // ------------------------------------------------------------------------

    async fn get_control_invites(
        &self,
        host_node_id: &str,
    ) -> Result<ControlInvitesResponse, StoreError>;

    async fn refresh_control_invite(
        &self,
        host_node_id: &str,
        kind: ControlInviteKind,
        now: DateTime<Utc>,
    ) -> Result<RefreshControlInviteStoreResult, StoreError>;

    async fn set_control_invite_enabled(
        &self,
        host_node_id: &str,
        kind: ControlInviteKind,
        enabled: bool,
        now: DateTime<Utc>,
    ) -> Result<RefreshControlInviteStoreResult, StoreError>;

    async fn redeem_control_invite(
        &self,
        code: &str,
        controller: &DeviceRecord,
        now: DateTime<Utc>,
    ) -> Result<RedeemControlInviteStoreResult, StoreError>;

    async fn list_control_sessions_for_host(
        &self,
        host_node_id: &str,
    ) -> Result<Vec<ControlSessionView>, StoreError>;

    async fn revoke_control_session(
        &self,
        session_id: &str,
        actor_node_id: &str,
        now: DateTime<Utc>,
    ) -> Result<(String, String), StoreError>;

    async fn ensure_web_gateway_device(
        &self,
        gateway_node_id: &str,
        now: DateTime<Utc>,
    ) -> Result<DeviceRecord, StoreError>;

    // ------------------------------------------------------------------------
    // Multi-Relay Registry (Peer-Contributed Server Hole-Punching & Relay)
    // ------------------------------------------------------------------------

    async fn upsert_relay_node(
        &self,
        owner: &DeviceRecord,
        req: &PublishRelayRequest,
        ttl_secs: i64,
        now: DateTime<Utc>,
    ) -> Result<(RelayEndpointView, Vec<String>), StoreError>;

    async fn delete_relay_node(
        &self,
        owner: &DeviceRecord,
        now: DateTime<Utc>,
    ) -> Result<Vec<String>, StoreError>;

    async fn list_visible_relays_for_node(
        &self,
        requester: &DeviceRecord,
        now: DateTime<Utc>,
    ) -> Result<Vec<RelayEndpointView>, StoreError>;

    async fn list_global_relays(
        &self,
        now: DateTime<Utc>,
    ) -> Result<Vec<RelayEndpointView>, StoreError>;

    // ------------------------------------------------------------------------
    // Hub Admin Console Store API
    // ------------------------------------------------------------------------

    async fn admin_overview_stats(
        &self,
        now: DateTime<Utc>,
    ) -> Result<AdminOverviewStats, StoreError>;

    async fn admin_list_accounts(
        &self,
        now: DateTime<Utc>,
    ) -> Result<Vec<AdminAccountView>, StoreError>;

    async fn admin_set_account_disabled(
        &self,
        account_id: &str,
        disabled: bool,
        now: DateTime<Utc>,
    ) -> Result<(AdminAccountView, Vec<String>), StoreError>;

    async fn admin_list_devices(
        &self,
        now: DateTime<Utc>,
    ) -> Result<Vec<AdminDeviceView>, StoreError>;

    async fn admin_revoke_device(
        &self,
        node_id: &str,
        now: DateTime<Utc>,
    ) -> Result<(Vec<String>, bool), StoreError>;

    async fn admin_restore_device(&self, node_id: &str) -> Result<(), StoreError>;

    async fn admin_delete_device(
        &self,
        node_id: &str,
    ) -> Result<(Vec<(String, Vec<String>)>, Vec<String>), StoreError>;

    async fn admin_list_relays(
        &self,
        now: DateTime<Utc>,
    ) -> Result<Vec<AdminRelayView>, StoreError>;

    async fn admin_evict_relay(&self, node_id: &str) -> Result<Vec<String>, StoreError>;

    async fn admin_rotate_mesh_group_invite(
        &self,
        group_id: &str,
        now: DateTime<Utc>,
    ) -> Result<(MeshGroupInviteView, Vec<String>), StoreError>;

    async fn admin_list_control_sessions(
        &self,
        now: DateTime<Utc>,
    ) -> Result<Vec<AdminControlSessionView>, StoreError>;

    async fn admin_revoke_control_session(
        &self,
        session_id: &str,
        now: DateTime<Utc>,
    ) -> Result<(String, String), StoreError>;

    async fn admin_list_audit_logs(
        &self,
        limit: usize,
    ) -> Result<Vec<AdminAuditLogView>, StoreError>;

    // ------------------------------------------------------------------------
    // Wildcard Public Domain Routes (`<slug>.<public_domain_base>`)
    // ------------------------------------------------------------------------

    async fn list_domain_routes_for_owner(
        &self,
        owner_account_id: &str,
        base_domain: &str,
        now: DateTime<Utc>,
    ) -> Result<Vec<DomainRouteView>, StoreError>;

    async fn admin_list_domain_routes(
        &self,
        base_domain: &str,
        now: DateTime<Utc>,
    ) -> Result<Vec<DomainRouteView>, StoreError>;

    async fn create_domain_route(
        &self,
        actor_account_id: Option<&str>,
        is_admin: bool,
        req: &CreateDomainRouteRequest,
        base_domain: &str,
        now: DateTime<Utc>,
    ) -> Result<DomainRouteView, StoreError>;

    async fn update_domain_route(
        &self,
        route_id: &str,
        actor_account_id: Option<&str>,
        is_admin: bool,
        req: &UpdateDomainRouteRequest,
        base_domain: &str,
        now: DateTime<Utc>,
    ) -> Result<DomainRouteView, StoreError>;

    async fn delete_domain_route(
        &self,
        route_id: &str,
        actor_account_id: Option<&str>,
        is_admin: bool,
    ) -> Result<(), StoreError>;

    async fn resolve_domain_route_by_slug(
        &self,
        slug: &str,
        requester_node_id: Option<&str>,
        bypass_peer_check: bool,
        base_domain: &str,
        now: DateTime<Utc>,
    ) -> Result<Option<DomainRouteView>, StoreError>;

    // ------------------------------------------------------------------------
    // Dual-Edition Billing, Plans, Subscriptions & Credit Ledger
    // ------------------------------------------------------------------------

    async fn get_billing_config(
        &self,
        fallback: &BillingPublicInfo,
    ) -> Result<BillingPublicInfo, StoreError>;

    async fn update_billing_config(
        &self,
        fallback: &BillingPublicInfo,
        req: &AdminUpdateBillingConfigRequest,
        now: DateTime<Utc>,
    ) -> Result<BillingPublicInfo, StoreError>;

    async fn list_billing_plans(
        &self,
        include_private: bool,
    ) -> Result<Vec<BillingPlanDto>, StoreError>;

    async fn get_billing_plan(&self, plan_id: &str) -> Result<Option<BillingPlanDto>, StoreError>;

    async fn upsert_billing_plan(
        &self,
        plan_id: &str,
        req: &AdminUpsertPlanRequest,
        now: DateTime<Utc>,
    ) -> Result<BillingPlanDto, StoreError>;

    async fn get_account_subscription(
        &self,
        account_id: &str,
        default_plan_id: &str,
        now: DateTime<Utc>,
    ) -> Result<AccountSubscriptionDto, StoreError>;

    async fn set_account_subscription(
        &self,
        account_id: &str,
        req: &AdminSetAccountSubscriptionRequest,
        now: DateTime<Utc>,
    ) -> Result<AccountSubscriptionDto, StoreError>;

    async fn get_account_usage_summary(
        &self,
        account_id: &str,
        now: DateTime<Utc>,
    ) -> Result<AccountUsageSummaryDto, StoreError>;

    async fn adjust_account_credits(
        &self,
        account_id: &str,
        req: &AdminAdjustCreditsRequest,
        now: DateTime<Utc>,
    ) -> Result<CreditLedgerEntryDto, StoreError>;

    async fn list_account_credit_ledger(
        &self,
        account_id: &str,
        limit: usize,
    ) -> Result<Vec<CreditLedgerEntryDto>, StoreError>;

    async fn list_account_node_ids(&self, account_id: &str) -> Result<Vec<String>, StoreError>;

    async fn list_online_node_ids(&self, now: DateTime<Utc>) -> Result<Vec<String>, StoreError>;

    /// Lightweight database liveness probe for `/ready` and `/metrics`.
    async fn health_check(&self) -> Result<(), StoreError>;

    /// Non-blocking passive WAL checkpoint to prevent unbounded WAL growth under continuous load.
    async fn wal_checkpoint_passive(&self) -> Result<(), StoreError>;

    /// Online consistent SQLite snapshot via `VACUUM INTO` (for operational backups / DR).
    async fn backup_to(&self, dest: &std::path::Path) -> Result<(), StoreError>;

    /// Installs or replaces the active offline-verified Enterprise License.
    async fn install_enterprise_license(
        &self,
        signed: &astmora_mesh::proto::SignedEnterpriseLicense,
        now: DateTime<Utc>,
    ) -> Result<(), StoreError>;

    /// Loads the most recently installed Enterprise License (if any).
    async fn get_active_enterprise_license(
        &self,
    ) -> Result<Option<astmora_mesh::proto::SignedEnterpriseLicense>, StoreError>;

    /// Removes all installed Enterprise Licenses.
    async fn delete_enterprise_license(&self) -> Result<bool, StoreError>;

    /// Updates an account's password hash and revokes all existing sessions.
    async fn update_account_password_and_revoke_sessions(
        &self,
        account_id: &str,
        new_password_hash: &str,
    ) -> Result<(), StoreError>;

    /// Exports non-secret personal data for GDPR portability (`GET /api/v1/auth/me/export`).
    async fn export_account_data(
        &self,
        account_id: &str,
    ) -> Result<serde_json::Value, StoreError>;

    /// Permanently deletes an account and cascades sessions/devices/owned spaces (`DELETE /api/v1/auth/me`).
    /// Returns the list of revoked `node_id`s so callers can disconnect active sockets.
    async fn delete_account_self(&self, account_id: &str) -> Result<Vec<String>, StoreError>;

    /// Loads persisted Hub Admin Console credentials (if initialized).
    async fn get_admin_credentials(&self) -> Result<Option<AdminCredentialsRecord>, StoreError>;

    /// Persists Hub Admin Console credentials (initial bootstrap or password/username update).
    async fn save_admin_credentials(
        &self,
        creds: &AdminCredentialsRecord,
    ) -> Result<(), StoreError>;

    /// Loads persisted Hub <-> `astmora-router` bridge config (falling back to env defaults).
    async fn get_gateway_bridge_config(
        &self,
        fallback: &GatewayBridgeConfig,
    ) -> Result<GatewayBridgeConfig, StoreError>;

    /// Persists Hub <-> `astmora-router` bridge config.
    async fn save_gateway_bridge_config(
        &self,
        cfg: &GatewayBridgeConfig,
        now: DateTime<Utc>,
    ) -> Result<GatewayBridgeConfig, StoreError>;

    /// Fetches the cached `astmora-router` API key provisioned for an account.
    async fn get_account_gateway_key(
        &self,
        account_id: &str,
    ) -> Result<Option<AccountGatewayKeyRecord>, StoreError>;

    /// Upserts an account's provisioned `astmora-router` API key record.
    async fn upsert_account_gateway_key(
        &self,
        rec: &AccountGatewayKeyRecord,
    ) -> Result<(), StoreError>;

    /// Counts accounts with provisioned `astmora-router` keys.
    async fn count_account_gateway_keys(&self) -> Result<usize, StoreError>;

    /// Lists all account IDs with provisioned `astmora-router` keys.
    async fn list_provisioned_gateway_account_ids(&self) -> Result<Vec<String>, StoreError>;

    /// Idempotently consumes Credits for `account_id` keyed by `ref_id`.
    /// Returns `(ledger_entry, newly_inserted)`.
    async fn consume_account_credits(
        &self,
        account_id: &str,
        credits: i64,
        reason: &str,
        ref_id: &str,
        now: DateTime<Utc>,
    ) -> Result<(CreditLedgerEntryDto, bool), StoreError>;
}
