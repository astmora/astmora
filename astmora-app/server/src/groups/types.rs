#![allow(unused_imports)]
use std::{
    collections::{HashMap, HashSet},
    path::{Component, Path, PathBuf},
    str::FromStr,
    sync::{Arc, Mutex},
    time::Duration,
};

use aes_gcm::{
    aead::{Aead, KeyInit, OsRng, Payload},
    Aes256Gcm, Nonce,
};
use astmora_mesh::{
    proto::{
        AddGroupAgentRequest, ArtifactRef, CreateGroupRequest, CreateGroupTaskRequest,
        DeviceCapabilitiesDto, GroupAgentView, GroupCatchupResponse, GroupEventView, GroupFileView,
        GroupKind, GroupMemberRole, GroupMemberView, GroupMention, GroupSpeakPolicy,
        GroupSummaryView, GroupTaskStatus, GroupTaskView, GroupTypingState, GroupView,
        HubBellEvent, JoinRequestView, PostGroupEventRequest, PostGroupSummaryRequest,
        PostGroupTypingRequest, ReviewGroupTaskRequest, ReviewJoinRequestBody,
        SubmitGroupTaskResultRequest, UpdateGroupAgentRequest, UpdateGroupMemberBody,
        UpdateGroupRequest, UploadGroupFileMeta, EVENT_MESSAGE, HEADER_NODE_ID, HEADER_NONCE,
        HEADER_SIGNATURE, HEADER_TIMESTAMP,
    },
    xfer::sha256_file,
    EndpointId, HubClient, Url,
};
use async_trait::async_trait;
use base64::{
    engine::general_purpose::{STANDARD as B64_STD, URL_SAFE_NO_PAD as B64_URL},
    Engine as _,
};
use chrono::{DateTime, Utc};
use curve25519_dalek::edwards::CompressedEdwardsY;
use futures::StreamExt;
use qrcode::{render::svg, QrCode};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256, Sha512};
use tokio::sync::{broadcast, mpsc, watch, Mutex as AsyncMutex, Notify};
use tokio_tungstenite::tungstenite::{client::IntoClientRequest, Message as WsMsg};
use uuid::Uuid;

use crate::{
    agent_mention_relay::{
        build_relay_mentions, resolve_human_mentions, DEFAULT_MAX_AGENT_CHAIN_DEPTH,
    },
    bus::{
        AttentionBus, AttentionLevel, ChoiceDelivery, ChoiceMode, ChoiceOption, ChoiceStatus,
        NewChoiceCard, NewNotice, ServiceNoticeLevel,
    },
    config::ConfigStore,
    domain::{AgentConfig, HotSession, SessionKind, SharedSqlite, HUB_AGENT_ID},
    group_logic::{
        build_incremental_group_prompt, evaluate_agent_trigger, event_is_e2ee_unreadable,
        event_is_failed_turn, event_reply_to_seq, event_sender_agent_id, event_sender_is_agent,
        is_silent_skip_reply, parse_relative_or_rfc3339, search_group_events, PromptBuildInput,
        SearchGroupQuery,
    },
    group_store::{
        CachedMembershipRow, GroupAgentSettings, GroupAgentSettingsWithCursor, GroupEnhancedStore,
    },
    llm::{ImageAttachment, MessageRole, ToolDefinition},
    local_groups::{
        is_local_group_id, is_state_machine_group_id, JoinedLocalGroupInfo, LocalGroupFileRow,
        LocalGroupStore, BUILTIN_FEEDBACK_GROUP_ID, LOCAL_NODE_ID,
    },
    mesh::MeshManager,
    runtime::{
        Runtime, RuntimeEvent, RuntimeHook, ToolContext, ToolExecutionOutput, ToolHookDecision,
        ToolProvider, ToolSafetyClass, TurnRequest,
    },
};

pub const INTERNAL_GROUP_STATE_KEY: &str = "__astmora.group_state";
pub const EVENT_E2EE_KEY: &str = "e2ee.key";
pub const EVENT_VOICE_CALL_SIGNAL: &str = "voice.call.signal";
pub const EVENT_VOICE_CALL_RECORD: &str = "voice.call.record";
pub(super) const E2EE_PLACEHOLDER_BODY: &str = "[e2ee:v1]";
pub(super) const DEFAULT_DAILY_WAKE_LIMIT: u32 = 20;
pub(super) const DEFAULT_APPROVAL_TIMEOUT_SECS: u64 = 60;
pub(super) const FALLBACK_POLL_SECS: u64 = 300;
pub(super) const MAX_AUTO_ATTEMPTS: u32 = 3;
pub(super) const RETRY_BACKOFF_SECS: [u64; 2] = [3, 8];
pub(super) const POST_EVENT_RETRY_BACKOFF_SECS: [u64; 2] = [1, 3];
pub(super) const PENDING_TURN_MAX_AGE_SECS: i64 = 15 * 60;
pub(super) const FAILED_TURN_MAX_AGE_SECS: i64 = 24 * 60 * 60;
pub(super) const MAX_FAILED_TURNS_STORED: usize = 50;
pub(super) const DEFAULT_SHUTDOWN_DRAIN_SECS: u64 = 12;

pub(super) fn default_wake_limit() -> u32 {
    DEFAULT_DAILY_WAKE_LIMIT
}

pub(super) fn default_approval_timeout() -> u64 {
    DEFAULT_APPROVAL_TIMEOUT_SECS
}

pub(super) fn default_true() -> bool {
    true
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct LocalGroupPolicy {
    #[serde(default)]
    pub speak_policy: GroupSpeakPolicy,
    #[serde(default = "default_wake_limit")]
    pub daily_wake_limit: u32,
    #[serde(default)]
    pub wakes_today: u32,
    #[serde(default)]
    pub wakes_date: String,
    #[serde(default = "default_approval_timeout")]
    pub approval_timeout_secs: u64,
    #[serde(default = "default_true")]
    pub auto_upload_exports: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub custom_space_dir: Option<String>,
    #[serde(default)]
    pub pinned: bool,
    #[serde(default)]
    pub muted: bool,
}

impl Default for LocalGroupPolicy {
    fn default() -> Self {
        Self {
            speak_policy: GroupSpeakPolicy::MentionOnly,
            daily_wake_limit: DEFAULT_DAILY_WAKE_LIMIT,
            wakes_today: 0,
            wakes_date: Utc::now().format("%Y-%m-%d").to_string(),
            approval_timeout_secs: DEFAULT_APPROVAL_TIMEOUT_SECS,
            auto_upload_exports: true,
            custom_space_dir: None,
            pinned: false,
            muted: false,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct GroupSettingsOverview {
    pub group: GroupView,
    pub policy: LocalGroupPolicy,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub my_role: Option<String>,
    pub self_node_id: String,
    pub self_device_name: String,
    pub has_key: bool,
    pub space_dir: String,
    pub default_space_dir: String,
    pub local_cache_files: usize,
    pub local_cache_bytes: u64,
    pub cloud_files: usize,
    pub cloud_bytes: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct GroupCacheClearResult {
    pub cleared_files: usize,
    pub cleared_bytes: u64,
    pub space_dir: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PendingAgentTurn {
    pub group_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub node_id: Option<String>,
    pub agent_id: String,
    #[serde(default)]
    pub agent_name: String,
    pub trigger_seq: i64,
    #[serde(default)]
    pub prev_seen: i64,
    #[serde(default)]
    pub attempts: u32,
    #[serde(default)]
    pub force: bool,
    pub created_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
    #[serde(default = "default_true")]
    pub must_reply: bool,
    #[serde(default)]
    pub trigger_reasons: Vec<String>,
    #[serde(default)]
    pub chain_depth: u32,
    #[serde(default)]
    pub chain_actors: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub search_count: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_count: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_tool: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_preview: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_at: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct FailedAgentTurn {
    pub group_id: String,
    pub agent_id: String,
    #[serde(default)]
    pub agent_name: String,
    pub trigger_seq: i64,
    pub error: String,
    #[serde(default)]
    pub attempts: u32,
    pub failed_at: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub(super) struct PersistedGroupState {
    #[serde(default)]
    pub(super) watermarks: HashMap<String, i64>,
    #[serde(default)]
    pub(super) read_seqs: HashMap<String, i64>,
    #[serde(default)]
    pub(super) group_keys: HashMap<String, String>,
    #[serde(default)]
    pub(super) agent_seen_seqs: HashMap<String, i64>,
    #[serde(default)]
    pub(super) policies: HashMap<String, LocalGroupPolicy>,
    #[serde(default)]
    pub(super) pending_agent_turns: Vec<PendingAgentTurn>,
    #[serde(default)]
    pub(super) failed_agent_turns: Vec<FailedAgentTurn>,
}

/// Real-time local WebSocket notification emitted by [`GroupManager`] so all clients attached
/// to this host (local loopback OR remote same-owner / paired multi-device clients) stay in sync.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct GroupWsSignal {
    pub event: String,
    pub group_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seq: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub node_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub typing: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sender_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preview: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mentioned_me: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub muted: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub self_sent: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub search_count: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_count: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_tool: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_preview: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_at: Option<String>,
}

/// Deterministic `astmora-core`-valid session ID for an agent's fixed external group chat window.
pub fn group_window_session_id(group_id: &str) -> String {
    let clean: String = group_id
        .trim()
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    let mut sid = if clean.is_empty() {
        "group-default".to_owned()
    } else {
        format!("group-{clean}")
    };
    if sid.len() > 64 {
        sid.truncate(64);
    }
    sid
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct GroupAvatarMemberView {
    pub id: String,
    pub name: String,
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub is_self: Option<bool>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct GroupListMetaResponse {
    pub groups: Vec<GroupView>,
    pub self_node_id: String,
    pub self_device_name: String,
    pub hub_url: String,
    pub read_seqs: HashMap<String, i64>,
    pub e2ee_groups: Vec<String>,
    #[serde(default)]
    pub pinned_groups: Vec<String>,
    #[serde(default)]
    pub muted_groups: Vec<String>,
    #[serde(default)]
    pub group_avatars: HashMap<String, Vec<GroupAvatarMemberView>>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct GroupBackgroundTask {
    pub group_id: String,
    pub agent_id: String,
    pub agent_name: String,
    pub session_id: String,
    pub goal: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trigger_seq: Option<i64>,
    pub started_at: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct GroupEventsPage {
    pub group_id: String,
    pub self_node_id: String,
    pub self_device_name: String,
    pub has_key: bool,
    pub latest_seq: i64,
    pub read_seq: i64,
    pub has_more: bool,
    pub events: Vec<GroupEventView>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub failed_turns: Vec<FailedAgentTurn>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pending_turns: Vec<PendingAgentTurn>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub background_tasks: Vec<GroupBackgroundTask>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct GroupInviteView {
    pub group_id: String,
    pub group_name: String,
    pub hub_url: String,
    pub has_key: bool,
    pub invite_uri: String,
    pub qr_svg: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct JoinInviteOutcome {
    pub group_id: String,
    pub key_imported: bool,
    pub already_member: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub join_request: Option<JoinRequestView>,
}

pub(super) fn random_bytes<const N: usize>() -> [u8; N] {
    use aes_gcm::aead::rand_core::RngCore;
    let mut out = [0u8; N];
    OsRng.fill_bytes(&mut out);
    out
}

pub fn generate_group_key_b64() -> String {
    let key = random_bytes::<32>();
    B64_URL.encode(key)
}

pub(super) fn decode_group_key_b64(key_b64: &str) -> Result<[u8; 32], String> {
    let raw = B64_URL
        .decode(key_b64.trim())
        .map_err(|_| "无效的群密钥格式（需要 Base64URL 编码）".to_owned())?;
    let arr: [u8; 32] = raw
        .try_into()
        .map_err(|_| "无效的群密钥长度（需要 32 字节 AES-256 密钥）".to_owned())?;
    Ok(arr)
}

pub(super) fn encrypt_group_body(group_id: &str, key_b64: &str, plaintext: &str) -> Result<Value, String> {
    let key_bytes = decode_group_key_b64(key_b64)?;
    let cipher =
        Aes256Gcm::new_from_slice(&key_bytes).map_err(|e| format!("初始化群加密器失败：{e}"))?;
    let nonce_bytes = random_bytes::<12>();
    let nonce = Nonce::from_slice(&nonce_bytes);
    let ct = cipher
        .encrypt(
            nonce,
            Payload {
                msg: plaintext.as_bytes(),
                aad: group_id.as_bytes(),
            },
        )
        .map_err(|_| "群消息加密失败".to_owned())?;
    Ok(json!({
        "v": 1,
        "alg": "aes-256-gcm",
        "nonce": B64_URL.encode(nonce_bytes),
        "ct": B64_URL.encode(ct),
    }))
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DecryptedGroupFile {
    pub id: String,
    pub group_id: String,
    pub uploader_node_id: String,
    pub uploader_name: String,
    pub file_name: String,
    pub mime_type: String,
    pub size_bytes: u64,
    pub sha256: String,
    pub storage_backend: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message_seq: Option<i64>,
    pub created_at: String,
    pub is_image: bool,
    pub encrypted: bool,
    pub locked: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DecryptedGroupFilesPage {
    pub group_id: String,
    pub storage_backend: String,
    pub files: Vec<DecryptedGroupFile>,
}


#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum GroupTriageDecision {
    Skip {
        reason: String,
    },
    Wake {
        reason: String,
        mention_seqs: Vec<i64>,
        open_target_tasks: Vec<String>,
    },
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct GroupSyncReport {
    pub catchup: GroupCatchupResponse,
    pub triage: GroupTriageDecision,
    pub untrusted_envelope: String,
    pub open_tasks: Vec<GroupTaskView>,
}

/// Pure deterministic (0-token) triage evaluator deciding whether local Agent runtime should wake.

#[derive(Clone, Debug)]
pub(super) struct LocalTypingEntry {
    pub(super) agent_name: String,
    pub(super) seq: Option<i64>,
    pub(super) search_count: u32,
    pub(super) tool_count: u32,
    pub(super) active_tool: Option<String>,
    pub(super) tool_preview: Option<String>,
    pub(super) started_at: String,
    pub(super) last_hub_push: Option<std::time::Instant>,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct RemoteTypingActivity {
    pub(crate) search_count: Option<u32>,
    pub(crate) tool_count: Option<u32>,
    pub(crate) active_tool: Option<String>,
    pub(crate) started_at: Option<String>,
}

#[derive(Clone, Debug)]
pub(super) struct RemoteTypingEntry {
    pub(super) group_id: String,
    pub(super) node_id: String,
    pub(super) agent_id: String,
    pub(super) agent_name: String,
    pub(super) trigger_seq: Option<i64>,
    pub(super) updated_at: DateTime<Utc>,
    pub(super) expires_at: DateTime<Utc>,
    pub(super) search_count: Option<u32>,
    pub(super) tool_count: Option<u32>,
    pub(super) active_tool: Option<String>,
    pub(super) started_at: Option<String>,
}

#[derive(Clone, Debug)]
pub(super) struct HubTypingJob {
    pub(super) group_id: String,
    pub(super) agent_id: String,
    pub(super) agent_name: String,
    pub(super) seq: Option<i64>,
    pub(super) typing: bool,
    pub(super) search_count: Option<u32>,
    pub(super) tool_count: Option<u32>,
    pub(super) active_tool: Option<String>,
    pub(super) started_at: Option<String>,
}


pub type FeedbackOwnerMessageHandler = Arc<dyn Fn(i64, String, String) + Send + Sync>;


#[derive(Clone, Debug, Serialize, Deserialize)]
pub(super) struct CachedGroupFileMeta {
    pub(super) meta: DecryptedGroupFile,
    pub(super) local_rel_path: String,
}

