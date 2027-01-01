#![allow(unused_imports)]

mod agents;
mod collab;
mod crypto_triage;
mod files;
mod hook;
mod lifecycle;
mod mesh_sync;
mod signals;
mod tools;
mod turns;
mod typing;
mod types;
#[cfg(test)]
mod tests;

pub use crypto_triage::{
    evaluate_triage, format_untrusted_group_envelope, is_sensitive_artifact_path,
};
pub use types::{
    generate_group_key_b64, DecryptedGroupFile, DecryptedGroupFilesPage, FailedAgentTurn,
    FeedbackOwnerMessageHandler, GroupAvatarMemberView, GroupBackgroundTask,
    GroupCacheClearResult, GroupEventsPage, GroupInviteView, GroupListMetaResponse,
    GroupSettingsOverview, GroupSyncReport, GroupTriageDecision, GroupWsSignal, JoinInviteOutcome,
    LocalGroupPolicy, PendingAgentTurn, EVENT_E2EE_KEY, EVENT_VOICE_CALL_RECORD,
    EVENT_VOICE_CALL_SIGNAL, INTERNAL_GROUP_STATE_KEY,
};
pub(crate) use types::RemoteTypingActivity;

use crypto_triage::*;
use hook::GroupRuntimeHook;
use tools::GroupToolProvider;
use types::*;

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

struct GroupInner {
    persisted: PersistedGroupState,
    last_reports: HashMap<String, GroupSyncReport>,
    stop_tx: Option<watch::Sender<bool>>,
    in_flight_agent_turns: HashMap<String, i64>,
    in_flight_turn_chains: HashMap<String, (u32, Vec<String>)>,
    shutting_down: bool,
    active_turn_count: usize,
    runtime_bridge_started: bool,
    session_to_group: HashMap<String, String>,
    active_bg_tasks: HashMap<String, GroupBackgroundTask>,
    fork_origin_seq: HashMap<String, i64>,
    fork_origin_chain: HashMap<String, (u32, Vec<String>)>,
    pending_callback_reply: HashMap<(String, String), Option<i64>>,
    pending_callback_chain: HashMap<(String, String), (u32, Vec<String>)>,
    direct_turn_active: HashSet<(String, String)>,
    active_turn_must_reply: HashMap<(String, String), bool>,
    skipped_turn_reasons: HashMap<(String, String), String>,
    posted_assistant_seqs: HashSet<(String, String, i64)>,
    manually_stopped_turns: HashSet<(String, String, i64)>,
    staged_agent_uploads: HashMap<(String, String), Vec<(String, String)>>,
    group_names: HashMap<String, String>,
    sync_locks: HashMap<String, Arc<AsyncMutex<()>>>,
    local_typing_active: HashMap<(String, String), LocalTypingEntry>,
    remote_typing_agents: HashMap<(String, String, String), RemoteTypingEntry>,
    typing_rx: Option<mpsc::UnboundedReceiver<HubTypingJob>>,
    account_mesh_all_group_ids: HashSet<String>,
    key_distributed_targets: HashMap<String, HashSet<String>>,
    key_history_scanned: HashSet<String>,
    last_mesh_all_reconcile: Option<std::time::Instant>,
    mesh_all_reconcile_lock: Arc<AsyncMutex<()>>,
}

struct DirectTurnGuard {
    mgr: GroupManager,
    key: (String, String),
}

impl Drop for DirectTurnGuard {
    fn drop(&mut self) {
        let mut guard = self.mgr.inner.lock().unwrap_or_else(|e| e.into_inner());
        guard.direct_turn_active.remove(&self.key);
    }
}

/// Local collaboration-group controller coordinating:
/// - dual-watermark `(W, S, L]` catch-up against `astmora-hub`
/// - real-time lightweight `@` bell WebSocket listener + low-frequency fallback poll
/// - deterministic 0-token triage & `<untrusted_group_data>` envelope formatting
/// - interactive `ChoiceBroker` Owner approvals (default DENY on timeout/cancel)
/// - `/astmora/xfer/1` peer artifact push + `astmora-core` `ToolProvider` / `RuntimeHook`

#[derive(Clone)]
pub struct GroupManager {
    inner: Arc<Mutex<GroupInner>>,
    runtime: Arc<Mutex<Option<Runtime>>>,
    local_store: Arc<Mutex<LocalGroupStore>>,
    enhanced_store: Arc<Mutex<GroupEnhancedStore>>,
    feedback_owner_handler: Arc<Mutex<Option<FeedbackOwnerMessageHandler>>>,
    mesh: MeshManager,
    bus: AttentionBus,
    config: ConfigStore,
    signal_tx: broadcast::Sender<GroupWsSignal>,
    voice_signal_tx: broadcast::Sender<(String, GroupEventView)>,
    typing_tx: mpsc::UnboundedSender<HubTypingJob>,
    turn_done_notify: Arc<Notify>,
    turn_stop_tx: watch::Sender<bool>,
}

struct InFlightTurnGuard {
    mgr: GroupManager,
    seen_key: String,
    group_id: String,
    agent_id: String,
    agent_name: String,
    trigger_seq: i64,
}

impl Drop for InFlightTurnGuard {
    fn drop(&mut self) {
        self.mgr.emit_agent_typing_for_seq(
            &self.group_id,
            &self.agent_id,
            &self.agent_name,
            Some(self.trigger_seq),
            false,
        );
        {
            let mut guard = self.mgr.inner.lock().unwrap_or_else(|e| e.into_inner());
            guard.in_flight_agent_turns.remove(&self.seen_key);
            guard.in_flight_turn_chains.remove(&self.seen_key);
            guard.active_turn_count = guard.active_turn_count.saturating_sub(1);
        }
        self.mgr.turn_done_notify.notify_waiters();
    }
}


impl GroupManager {
    pub fn new(config: ConfigStore, mesh: MeshManager, bus: AttentionBus) -> Self {
        let mut persisted = config
            .load_internal_json::<PersistedGroupState>(INTERNAL_GROUP_STATE_KEY)
            .ok()
            .flatten()
            .unwrap_or_default();
        persisted
            .failed_agent_turns
            .retain(|f| !is_failed_expired(f));
        if persisted.failed_agent_turns.len() > MAX_FAILED_TURNS_STORED {
            let drop_count = persisted.failed_agent_turns.len() - MAX_FAILED_TURNS_STORED;
            persisted.failed_agent_turns.drain(0..drop_count);
        }
        let (signal_tx, _) = broadcast::channel(256);
        let (voice_signal_tx, _) = broadcast::channel(256);
        let (typing_tx, typing_rx) = mpsc::unbounded_channel();
        let (turn_stop_tx, _) = watch::channel(false);
        Self {
            inner: Arc::new(Mutex::new(GroupInner {
                persisted,
                last_reports: HashMap::new(),
                stop_tx: None,
                in_flight_agent_turns: HashMap::new(),
                in_flight_turn_chains: HashMap::new(),
                shutting_down: false,
                active_turn_count: 0,
                runtime_bridge_started: false,
                session_to_group: HashMap::new(),
                active_bg_tasks: HashMap::new(),
                fork_origin_seq: HashMap::new(),
                fork_origin_chain: HashMap::new(),
                pending_callback_reply: HashMap::new(),
                pending_callback_chain: HashMap::new(),
                direct_turn_active: HashSet::new(),
                active_turn_must_reply: HashMap::new(),
                skipped_turn_reasons: HashMap::new(),
                posted_assistant_seqs: HashSet::new(),
                manually_stopped_turns: HashSet::new(),
                staged_agent_uploads: HashMap::new(),
                group_names: HashMap::new(),
                sync_locks: HashMap::new(),
                local_typing_active: HashMap::new(),
                remote_typing_agents: HashMap::new(),
                typing_rx: Some(typing_rx),
                account_mesh_all_group_ids: HashSet::new(),
                key_distributed_targets: HashMap::new(),
                key_history_scanned: HashSet::new(),
                last_mesh_all_reconcile: None,
                mesh_all_reconcile_lock: Arc::new(AsyncMutex::new(())),
            })),
            runtime: Arc::new(Mutex::new(None)),
            local_store: Arc::new(Mutex::new(
                LocalGroupStore::in_memory().expect("init in-memory local group store"),
            )),
            enhanced_store: Arc::new(Mutex::new(
                GroupEnhancedStore::in_memory().expect("init in-memory group enhanced store"),
            )),
            feedback_owner_handler: Arc::new(Mutex::new(None)),
            mesh,
            bus,
            config,
            signal_tx,
            voice_signal_tx,
            typing_tx,
            turn_done_notify: Arc::new(Notify::new()),
            turn_stop_tx,
        }
    }

    pub fn attach_local_db(&self, db: SharedSqlite) -> Result<(), String> {
        let store = LocalGroupStore::open(db.clone())?;
        // Retired built-in `lgrp_feedback_triage` group is no longer seeded; feedback & tickets
        // live natively in the Unified Task Center (`work_tasks`).
        let enhanced = GroupEnhancedStore::open(db)?;
        let legacy_seen = {
            let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            guard.persisted.agent_seen_seqs.clone()
        };
        for (seen_key, seq) in legacy_seen {
            if seq > 0 {
                if let Some((gid, aid)) = seen_key.split_once(':') {
                    let _ = enhanced.seed_cursor_if_empty(gid, aid, seq);
                }
            }
        }
        if let Ok(local_groups) = store.list_groups() {
            for grp in local_groups {
                if grp.group_kind == GroupKind::StateMachine {
                    continue;
                }
                if let Ok(agents) = store.list_agents(&grp.id, "本机") {
                    let _ =
                        enhanced.sync_group_memberships(&grp.id, &grp.name, LOCAL_NODE_ID, &agents);
                }
            }
        }
        *self.local_store.lock().unwrap_or_else(|e| e.into_inner()) = store;
        *self
            .enhanced_store
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = enhanced;
        Ok(())
    }

    pub fn attach_feedback_owner_handler(&self, handler: FeedbackOwnerMessageHandler) {
        *self
            .feedback_owner_handler
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some(handler);
    }

    pub(super) fn attached_feedback_owner_handler(&self) -> Option<FeedbackOwnerMessageHandler> {
        self.feedback_owner_handler
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// Posts a structured message into the built-in 「问题与优化反馈群」 (`lgrp_feedback_triage`)
    /// and pushes live WS updates to clients WITHOUT triggering inter-agent `@mention` loops.
    pub async fn post_feedback_group_event(
        &self,
        body: &str,
        payload: Value,
        suppress_toast: bool,
    ) -> Result<GroupEventView, String> {
        let store = self.local_store();
        let _ = store.ensure_builtin_feedback_group();
        let sender_name = payload
            .get("sender_agent_name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("智能中枢")
            .to_owned();
        let req = PostGroupEventRequest {
            kind: EVENT_MESSAGE.to_owned(),
            task_id: None,
            body: body.to_owned(),
            payload,
            mentions: Vec::new(),
            artifact: None,
        };
        let mut ev = store.post_event(BUILTIN_FEEDBACK_GROUP_ID, LOCAL_NODE_ID, &sender_name, &req)?;
        self.enrich_events_with_files(BUILTIN_FEEDBACK_GROUP_ID, std::slice::from_mut(&mut ev))
            .await;
        if suppress_toast {
            self.emit_signal("updated", BUILTIN_FEEDBACK_GROUP_ID, Some(ev.seq));
        } else {
            self.emit_message_signal_from_event(
                BUILTIN_FEEDBACK_GROUP_ID,
                &ev,
                LOCAL_NODE_ID,
                false,
            )
            .await;
        }
        Ok(ev)
    }

    /// Idempotently creates or syncs a dedicated local project-team collaboration group
    /// (`local_chat`) tagged `[project:<slug>]`, joins all project team agents (`lead`, `qa`,
    /// optional `ui`, optional domain `pm`, plus `intelligence-hub`), and posts an onboarding
    /// kickoff card when freshly created.
    pub async fn ensure_project_team_group(
        &self,
        project_slug: &str,
        project_name: &str,
        studio_project_id: &str,
        repo_dir: &str,
        member_agent_ids: &[String],
    ) -> Result<GroupView, String> {
        let slug = project_slug.trim().to_ascii_lowercase();
        if slug.is_empty() {
            return Err("project_slug cannot be empty".to_owned());
        }
        let tag = format!("[project:{slug}]");
        let display_name = if project_name.trim().is_empty() {
            slug.clone()
        } else {
            project_name.trim().to_owned()
        };
        let group_title = format!("「{display_name}」项目组协同群");
        let mut dedup_members: Vec<String> = Vec::new();
        for raw in member_agent_ids {
            let aid = raw.trim();
            if !aid.is_empty() && !dedup_members.iter().any(|x| x == aid) {
                dedup_members.push(aid.to_owned());
            }
        }
        if !dedup_members.iter().any(|x| x == "intelligence-hub") {
            dedup_members.push("intelligence-hub".to_owned());
        }

        let store = self.local_store();
        let existing = store
            .list_groups()
            .unwrap_or_default()
            .into_iter()
            .find(|g| g.description.contains(&tag));

        if let Some(grp) = existing {
            let rt = self.attached_runtime();
            let device_label = self.local_device_label().await;
            let current_ids: std::collections::HashSet<String> = store
                .list_agents(&grp.id, &device_label)
                .unwrap_or_default()
                .into_iter()
                .map(|a| a.agent_id)
                .collect();
            for aid in &dedup_members {
                if current_ids.contains(aid) {
                    continue;
                }
                let (aname, desc) = rt
                    .as_ref()
                    .and_then(|r| r.agents().get(aid).ok())
                    .map(|c| (c.display_name().to_owned(), c.description))
                    .unwrap_or_else(|| (aid.clone(), String::new()));
                let _ = store.add_agent(&grp.id, aid, &aname, None, &desc, &device_label);
            }
            self.emit_signal("updated", &grp.id, Some(grp.latest_seq));
            return store.get_group(&grp.id);
        }

        let studio_hint = if studio_project_id.trim().is_empty() {
            "（待绑定 Studio 项目）".to_owned()
        } else {
            format!("Studio: {}", studio_project_id.trim())
        };
        let desc = format!(
            "{tag} 项目「{display_name}」专属产研协同群（{studio_hint}）· 成员物理隔离，共性走共享方法论 Skill"
        );
        let grp = self
            .create_local_group(
                &group_title,
                &desc,
                GroupKind::LocalChat,
                None,
                None,
                &dedup_members,
            )
            .await?;

        let roster_mentions: Vec<String> = dedup_members
            .iter()
            .map(|aid| format!("`@{aid}`"))
            .collect();
        let welcome = format!(
            "🎉 **项目组「{display_name}」已正式建群开张**\n\
             - 项目标识：`{slug}`\n\
             - 项目管理 Studio：`{}`\n\
             - 独立代码仓库：`{}`\n\
             - 群内协作成员：{}\n\n\
             本群将实时同步 Studio 的立项快照、需求变更（`stale`）、评审结果、提测、Bug 与验收通知；你也可以随时直接 `@` 任意成员讨论需求、看原型、查用例或提 Bug。",
            if studio_project_id.trim().is_empty() {
                "-"
            } else {
                studio_project_id.trim()
            },
            if repo_dir.trim().is_empty() {
                "-"
            } else {
                repo_dir.trim()
            },
            roster_mentions.join(" · ")
        );
        let _ = self
            .post_local_notice_to_group_id(
                &grp.id,
                "智能中枢",
                &welcome,
                json!({
                    "event_type": "project_group.created",
                    "project_slug": slug,
                    "studio_project_id": studio_project_id,
                    "repo_dir": repo_dir,
                }),
            )
            .await;

        store.get_group(&grp.id)
    }

    pub(super) async fn post_local_notice_to_group_id(
        &self,
        gid: &str,
        sender_name: &str,
        body: &str,
        payload: Value,
    ) -> Result<GroupEventView, String> {
        let req = PostGroupEventRequest {
            kind: EVENT_MESSAGE.to_owned(),
            task_id: None,
            body: body.to_owned(),
            payload,
            mentions: Vec::new(),
            artifact: None,
        };
        let store = self.local_store();
        let mut ev = store.post_event(gid, LOCAL_NODE_ID, sender_name, &req)?;
        self.enrich_events_with_files(gid, std::slice::from_mut(&mut ev))
            .await;
        self.emit_message_signal_from_event(gid, &ev, LOCAL_NODE_ID, false)
            .await;
        Ok(ev)
    }

    /// Posts a structured delivery status update into the project's `[project:<slug>]` local
    /// group chat (auto-creating the group from the project's active agents if missing) and pushes
    /// live WS updates to clients WITHOUT triggering runaway inter-agent loops.
    pub async fn post_project_team_notice(
        &self,
        project_slug: &str,
        sender_name: &str,
        body: &str,
        payload: Value,
    ) -> Result<Option<GroupEventView>, String> {
        let slug = project_slug.trim().to_ascii_lowercase();
        if slug.is_empty() {
            return Ok(None);
        }
        let tag = format!("[project:{slug}]");
        let store = self.local_store();
        let mut group_id = store
            .list_groups()
            .unwrap_or_default()
            .into_iter()
            .find(|g| g.description.contains(&tag))
            .map(|g| g.id);

        if group_id.is_none() {
            if let Some(rt) = self.attached_runtime() {
                let owned_key = format!("projects/{slug}");
                let prefix = format!("proj-{slug}");
                let members: Vec<String> = rt
                    .agents()
                    .list()
                    .unwrap_or_default()
                    .into_iter()
                    .filter(|a| {
                        !a.is_hub
                            && (a.owned_projects.iter().any(|p| p.eq_ignore_ascii_case(&owned_key))
                                || a.id == prefix
                                || a.id.starts_with(&format!("{prefix}-")))
                    })
                    .map(|a| a.id)
                    .collect();
                if !members.is_empty() {
                    let pname = payload
                        .get("project_name")
                        .and_then(Value::as_str)
                        .unwrap_or(&slug);
                    let studio_pid = payload
                        .get("studio_project_id")
                        .and_then(Value::as_str)
                        .unwrap_or("");
                    let repo_dir = payload
                        .get("repo_path")
                        .and_then(Value::as_str)
                        .unwrap_or("");
                    if let Ok(grp) = self
                        .ensure_project_team_group(&slug, pname, studio_pid, repo_dir, &members)
                        .await
                    {
                        group_id = Some(grp.id);
                    }
                }
            }
        }

        let Some(gid) = group_id else {
            return Ok(None);
        };
        let ev = self
            .post_local_notice_to_group_id(&gid, sender_name, body, payload)
            .await?;
        Ok(Some(ev))
    }

    pub(super) fn local_store(&self) -> LocalGroupStore {
        self.local_store
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub(super) fn enhanced_store(&self) -> GroupEnhancedStore {
        self.enhanced_store
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub(super) fn sync_lock_for(&self, group_id: &str) -> Arc<AsyncMutex<()>> {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        guard
            .sync_locks
            .entry(group_id.to_owned())
            .or_insert_with(|| Arc::new(AsyncMutex::new(())))
            .clone()
    }

    pub(super) fn invalidate_agent_prompt_caches(&self, agent_id: &str) {
        if let Some(rt) = self.attached_runtime() {
            rt.invalidate_capability_snapshots_for_agent(agent_id);
        }
    }

    pub(super) async fn local_device_label(&self) -> String {
        let name = self.mesh.status_view().await.device_name;
        let trimmed = name.trim();
        if trimmed.is_empty() {
            "本机".to_owned()
        } else {
            trimmed.to_owned()
        }
    }

    pub(super) async fn effective_self_node_id_for_group(&self, group_id: &str) -> Result<String, String> {
        if is_local_group_id(group_id) {
            Ok(LOCAL_NODE_ID.to_owned())
        } else {
            let hub = self.hub().await?;
            Ok(hub.node_id().to_string())
        }
    }

    pub fn attach_runtime(&self, runtime: Runtime) {
        *self.runtime.lock().unwrap_or_else(|e| e.into_inner()) = Some(runtime.clone());
        let should_start_bridge = {
            let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            if guard.runtime_bridge_started {
                false
            } else {
                guard.runtime_bridge_started = true;
                true
            }
        };
        if should_start_bridge {
            self.spawn_runtime_event_bridge(runtime);
        }
    }

    pub(super) fn resolve_group_id_for_session(&self, session_id: &str) -> Option<String> {
        {
            let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(gid) = guard.session_to_group.get(session_id) {
                return Some(gid.clone());
            }
        }
        let rest = session_id.strip_prefix("group-")?;
        if (rest.starts_with("grp_") || rest.starts_with("lgrp_") || rest.starts_with("smgrp_"))
            && !rest.is_empty()
        {
            return Some(rest.to_owned());
        }
        None
    }

    pub(super) fn resolve_agent_display_name(&self, runtime: &Runtime, agent_id: &str) -> String {
        runtime
            .agents()
            .get(agent_id)
            .ok()
            .map(|cfg| cfg.display_name().to_owned())
            .unwrap_or_else(|| agent_id.to_owned())
    }


    pub(super) fn attached_runtime(&self) -> Option<Runtime> {
        self.runtime
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub fn subscribe_signals(&self) -> broadcast::Receiver<GroupWsSignal> {
        self.signal_tx.subscribe()
    }

    pub fn subscribe_voice_signals(&self) -> broadcast::Receiver<(String, GroupEventView)> {
        self.voice_signal_tx.subscribe()
    }

    pub async fn local_identity(&self) -> (String, String) {
        let (node_id, _) = self.mesh.local_device_identity().await;
        let label = self.local_device_label().await;
        (node_id, label)
    }

    pub async fn resolve_group_name_or_id(&self, group_id: &str) -> String {
        self.resolve_group_name(group_id)
            .await
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| group_id.to_owned())
    }


    pub fn tool_provider(&self) -> Arc<dyn ToolProvider> {
        Arc::new(GroupToolProvider {
            groups: self.clone(),
        })
    }

    pub fn runtime_hook(&self) -> Arc<dyn RuntimeHook> {
        Arc::new(GroupRuntimeHook {
            groups: self.clone(),
        })
    }
}
