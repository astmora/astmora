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

use super::*;

impl GroupManager {
    pub fn group_key_for(&self, group_id: &str) -> Option<String> {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .persisted
            .group_keys
            .get(group_id)
            .cloned()
    }

    pub fn set_group_key(&self, group_id: &str, key_b64: &str) -> Result<(), String> {
        let _ = decode_group_key_b64(key_b64)?;
        let clean = key_b64.trim().to_owned();
        {
            let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            let changed = guard
                .persisted
                .group_keys
                .get(group_id)
                .map(|existing| existing != &clean)
                .unwrap_or(true);
            guard
                .persisted
                .group_keys
                .insert(group_id.to_owned(), clean);
            if changed {
                guard.key_distributed_targets.remove(group_id);
            }
            self.save_persisted(&guard.persisted);
        }
        let _ = self.enhanced_store().clear_group_events_cache(group_id);
        self.emit_signal("updated", group_id, None);
        Ok(())
    }

    pub fn read_seq_for(&self, group_id: &str) -> i64 {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .persisted
            .read_seqs
            .get(group_id)
            .copied()
            .unwrap_or(0)
    }

    pub fn mark_read(&self, group_id: &str, seq: i64) -> i64 {
        let updated = {
            let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            let entry = guard
                .persisted
                .read_seqs
                .entry(group_id.to_owned())
                .or_insert(0);
            if seq > *entry {
                *entry = seq;
                let val = *entry;
                self.save_persisted(&guard.persisted);
                val
            } else {
                *entry
            }
        };
        self.emit_signal("read", group_id, Some(updated));
        updated
    }

    /// Scans incoming events for `e2ee.key` envelopes addressed to `self_node_id`, unwraps &
    /// persists any discovered group key, then decrypts any E2EE message events in-place.
    pub(super) fn process_e2ee_batch(&self, hub: &HubClient, group_id: &str, events: &mut [GroupEventView]) {
        let self_node_id = hub.node_id().to_string();
        let my_seed = hub.secret_key_bytes();

        // Pass 1: unwrap any key-share envelope addressed to this host, and record already-covered
        // peer targets so account mesh-all groups never emit duplicate key-share events.
        let mut any_key_changed = false;
        let mut observed_targets: Vec<String> = Vec::new();
        for ev in events.iter() {
            if ev.kind != EVENT_E2EE_KEY {
                continue;
            }
            if let Some(target) = ev
                .payload
                .get("target_node_id")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                observed_targets.push(target.to_owned());
            }
            if let Ok(unwrapped_key) = unwrap_group_key_from_peer(
                &my_seed,
                &self_node_id,
                &ev.sender_node_id,
                group_id,
                &ev.payload,
            ) {
                let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
                let changed = guard
                    .persisted
                    .group_keys
                    .get(group_id)
                    .map(|existing| existing != &unwrapped_key)
                    .unwrap_or(true);
                if changed {
                    let is_auto_mesh_all_envelope = ev
                        .payload
                        .get("auto_mesh_all")
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
                    let already_has_key = guard.persisted.group_keys.contains_key(group_id);
                    // Deterministic tie-breaker if two devices race to seed the initial auto-mesh
                    // key simultaneously: lexicographically smaller sender_node_id wins so every
                    // device converges to the exact same key without split-brain.
                    let accept = !already_has_key
                        || !is_auto_mesh_all_envelope
                        || ev.sender_node_id < self_node_id;
                    if accept {
                        guard
                            .persisted
                            .group_keys
                            .insert(group_id.to_owned(), unwrapped_key);
                        self.save_persisted(&guard.persisted);
                        any_key_changed = true;
                    }
                }
            }
        }
        if !observed_targets.is_empty() {
            let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            let entry = guard
                .key_distributed_targets
                .entry(group_id.to_owned())
                .or_default();
            for target in observed_targets {
                entry.insert(target);
            }
        }
        if any_key_changed {
            let _ = self.enhanced_store().clear_group_events_cache(group_id);
            self.emit_signal("updated", group_id, None);
        }

        // Pass 2: decrypt any E2EE message payloads using the local key.
        let key_opt = self.group_key_for(group_id);
        for ev in events.iter_mut() {
            Self::decrypt_event_in_place(group_id, key_opt.as_deref(), ev);
        }
    }

    pub(super) fn decrypt_event_in_place(group_id: &str, key_opt: Option<&str>, ev: &mut GroupEventView) {
        let Some(e2ee) = ev.payload.get("e2ee").cloned() else {
            return;
        };
        let status = match key_opt {
            Some(key_b64) => match decrypt_group_body(group_id, key_b64, &e2ee) {
                Ok(plaintext) => {
                    ev.body = plaintext;
                    "decrypted"
                }
                Err(_) => {
                    ev.body = "🔒 群密钥不匹配，无法解密此消息".to_owned();
                    "decrypt_failed"
                }
            },
            None => {
                ev.body = "🔒 此消息已端到端加密（导入群邀请链接或等待群主分发密钥后即可解密）"
                    .to_owned();
                "locked"
            }
        };
        if let Some(obj) = ev.payload.as_object_mut() {
            obj.remove("e2ee");
            obj.insert("e2ee_status".to_owned(), Value::String(status.to_owned()));
        }
    }

    pub(super) fn save_persisted(&self, persisted: &PersistedGroupState) {
        let _ = self.config.save_internal_json(
            INTERNAL_GROUP_STATE_KEY,
            "Persisted Astmora Collaboration Group watermarks and local triage policies",
            persisted,
        );
    }

    pub fn watermark_for(&self, group_id: &str) -> i64 {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .persisted
            .watermarks
            .get(group_id)
            .copied()
            .unwrap_or(0)
    }

    pub fn policy_for(&self, group_id: &str) -> LocalGroupPolicy {
        let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(policy) = guard.persisted.policies.get(group_id) {
            return policy.clone();
        }
        let mut default_policy = LocalGroupPolicy::default();
        if guard.account_mesh_all_group_ids.contains(group_id) {
            default_policy.pinned = true;
        }
        default_policy
    }

    pub fn set_policy(&self, group_id: &str, mut policy: LocalGroupPolicy) -> LocalGroupPolicy {
        policy.custom_space_dir = policy
            .custom_space_dir
            .take()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty() && Path::new(s).is_absolute());
        {
            let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            guard
                .persisted
                .policies
                .insert(group_id.to_owned(), policy.clone());
            self.save_persisted(&guard.persisted);
        }
        self.emit_signal("updated", group_id, None);
        policy
    }

    pub fn last_sync_report(&self, group_id: &str) -> Option<GroupSyncReport> {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .last_reports
            .get(group_id)
            .cloned()
    }

    pub(super) async fn hub(&self) -> Result<Arc<HubClient>, String> {
        self.mesh.active_hub_client().await
    }

    pub async fn list_groups(&self, scope: Option<&str>) -> Result<Vec<GroupView>, String> {
        if scope == Some("public") {
            let hub = self.hub().await?;
            let resp = hub
                .list_groups(scope)
                .await
                .map_err(|e| format!("查询协作群列表失败：{e}"))?;
            return Ok(resp.groups);
        }
        let mut combined = self.local_store().list_groups().unwrap_or_default();
        if let Ok(hub) = self.hub().await {
            if let Ok(resp) = hub.list_groups(scope).await {
                combined.extend(resp.groups);
            }
        }
        combined.sort_by_key(|g| !g.is_account_mesh_all);
        Ok(combined)
    }

    pub async fn list_groups_with_meta(
        &self,
        scope: Option<&str>,
    ) -> Result<GroupListMetaResponse, String> {
        let mesh_status = self.mesh.status_view().await;
        let (mut groups, self_node_id, hub_url) = if scope == Some("public") {
            let hub = self.hub().await?;
            let resp = hub
                .list_groups(scope)
                .await
                .map_err(|e| format!("查询协作群列表失败：{e}"))?;
            (
                resp.groups,
                hub.node_id().to_string(),
                hub.hub_url().to_string().trim_end_matches('/').to_owned(),
            )
        } else {
            let mut combined = self.local_store().list_groups().unwrap_or_default();
            let (nid, url) = if let Ok(hub) = self.hub().await {
                if let Ok(resp) = hub.list_groups(scope).await {
                    combined.extend(resp.groups);
                }
                (
                    hub.node_id().to_string(),
                    hub.hub_url().to_string().trim_end_matches('/').to_owned(),
                )
            } else {
                (LOCAL_NODE_ID.to_owned(), String::new())
            };
            combined.sort_by_key(|g| !g.is_account_mesh_all);
            (combined, nid, url)
        };
        let has_account_mesh_all = groups.iter().any(|g| g.is_account_mesh_all);
        let (read_seqs, e2ee_groups, pinned_groups, muted_groups) = {
            let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            for g in &mut groups {
                if !g.name.trim().is_empty() {
                    guard
                        .group_names
                        .insert(g.id.clone(), g.name.trim().to_owned());
                }
                if g.is_account_mesh_all {
                    guard.account_mesh_all_group_ids.insert(g.id.clone());
                }
            }
            let mut pinned: Vec<String> = guard
                .persisted
                .policies
                .iter()
                .filter(|(_, p)| p.pinned)
                .map(|(k, _)| k.clone())
                .collect();
            for g in &groups {
                if g.is_account_mesh_all
                    && !guard.persisted.policies.contains_key(&g.id)
                    && !pinned.iter().any(|id| id == &g.id)
                {
                    pinned.push(g.id.clone());
                }
            }
            let muted: Vec<String> = guard
                .persisted
                .policies
                .iter()
                .filter(|(_, p)| p.muted)
                .map(|(k, _)| k.clone())
                .collect();
            (
                guard.persisted.read_seqs.clone(),
                guard.persisted.group_keys.keys().cloned().collect(),
                pinned,
                muted,
            )
        };
        if has_account_mesh_all && scope != Some("public") {
            self.spawn_account_mesh_all_reconcile(false);
        }
        let group_avatars = self
            .build_group_avatars(&groups, &self_node_id, &mesh_status.device_name)
            .await;
        Ok(GroupListMetaResponse {
            groups,
            self_node_id,
            self_device_name: mesh_status.device_name,
            hub_url,
            read_seqs,
            e2ee_groups,
            pinned_groups,
            muted_groups,
            group_avatars,
        })
    }

    pub(super) async fn build_group_avatars(
        &self,
        groups: &[GroupView],
        self_node_id: &str,
        self_device_name: &str,
    ) -> HashMap<String, Vec<GroupAvatarMemberView>> {
        let rt_opt = self.attached_runtime();
        let hub_opt = self.hub().await.ok();
        let dev_label = if self_device_name.trim().is_empty() {
            "本机".to_owned()
        } else {
            self_device_name.trim().to_owned()
        };

        let futs = groups.iter().map(|g| {
            let gid = g.id.clone();
            let self_nid = self_node_id.to_owned();
            let dev_name = dev_label.clone();
            let rt = rt_opt.clone();
            let hub = hub_opt.clone();
            async move {
                let mut tiles: Vec<GroupAvatarMemberView> = Vec::new();
                let mut seen_agents: HashSet<String> = HashSet::new();
                let mut seen_nodes: HashSet<String> = HashSet::new();

                let resolve_agent_display = |aid: &str, fallback_nick: Option<&str>, fallback_name: &str| -> String {
                    if let Some(nick) = fallback_nick.map(str::trim).filter(|s| !s.is_empty()) {
                        return nick.to_owned();
                    }
                    if let Some(ref runtime) = rt {
                        if let Ok(cfg) = runtime.agents().get(aid) {
                            return cfg.display_name().to_owned();
                        }
                    }
                    let trimmed = fallback_name.trim();
                    if !trimmed.is_empty() {
                        trimmed.to_owned()
                    } else {
                        aid.to_owned()
                    }
                };

                if is_local_group_id(&gid) {
                    if let Ok(agents) = self.local_store().list_agents(&gid, &dev_name) {
                        for a in agents {
                            if tiles.len() >= 9 {
                                break;
                            }
                            if seen_agents.insert(a.agent_id.clone()) {
                                let name = resolve_agent_display(
                                    &a.agent_id,
                                    a.nickname.as_deref(),
                                    &a.agent_name,
                                );
                                tiles.push(GroupAvatarMemberView {
                                    id: a.agent_id.clone(),
                                    name,
                                    kind: "agent".to_owned(),
                                    agent_id: Some(a.agent_id),
                                    is_self: None,
                                });
                            }
                        }
                    }
                    if tiles.len() < 9 {
                        tiles.push(GroupAvatarMemberView {
                            id: LOCAL_NODE_ID.to_owned(),
                            name: dev_name,
                            kind: "member".to_owned(),
                            agent_id: None,
                            is_self: Some(true),
                        });
                    }
                } else {
                    let mut fetched_agents = false;
                    if let Some(ref hub_client) = hub {
                        let (ag_res, mem_res) = tokio::join!(
                            tokio::time::timeout(
                                Duration::from_millis(1500),
                                hub_client.list_group_agents(&gid),
                            ),
                            tokio::time::timeout(
                                Duration::from_millis(1500),
                                hub_client.list_group_members(&gid),
                            ),
                        );
                        if let Ok(Ok(resp)) = ag_res {
                            fetched_agents = true;
                            for a in resp.agents {
                                if tiles.len() >= 9 {
                                    break;
                                }
                                if seen_agents.insert(a.agent_id.clone()) {
                                    let name = resolve_agent_display(
                                        &a.agent_id,
                                        a.nickname.as_deref(),
                                        &a.agent_name,
                                    );
                                    tiles.push(GroupAvatarMemberView {
                                        id: a.agent_id.clone(),
                                        name,
                                        kind: "agent".to_owned(),
                                        agent_id: Some(a.agent_id),
                                        is_self: None,
                                    });
                                }
                            }
                        }
                        if let Ok(Ok(resp)) = mem_res {
                            for m in resp.members {
                                if tiles.len() >= 9 {
                                    break;
                                }
                                if seen_nodes.insert(m.node_id.clone()) {
                                    let is_self = !self_nid.is_empty() && m.node_id == self_nid;
                                    let name = if !m.device_name.trim().is_empty() {
                                        m.device_name.trim().to_owned()
                                    } else {
                                        m.node_id.clone()
                                    };
                                    tiles.push(GroupAvatarMemberView {
                                        id: m.node_id,
                                        name,
                                        kind: "member".to_owned(),
                                        agent_id: None,
                                        is_self: is_self.then_some(true),
                                    });
                                }
                            }
                        }
                    }
                    if !fetched_agents {
                        if let Ok(cached) = self.enhanced_store().list_memberships_for_group(&gid) {
                            for row in cached {
                                if tiles.len() >= 9 {
                                    break;
                                }
                                if seen_agents.insert(row.agent_id.clone()) {
                                    let name = resolve_agent_display(
                                        &row.agent_id,
                                        row.nickname.as_deref(),
                                        &row.agent_id,
                                    );
                                    tiles.push(GroupAvatarMemberView {
                                        id: row.agent_id.clone(),
                                        name,
                                        kind: "agent".to_owned(),
                                        agent_id: Some(row.agent_id),
                                        is_self: None,
                                    });
                                }
                            }
                        }
                    }
                }
                (gid, tiles)
            }
        });

        futures::future::join_all(futs).await.into_iter().collect()
    }

    pub async fn create_local_group(
        &self,
        name: &str,
        description: &str,
        group_kind: GroupKind,
        state_machine_kind: Option<&str>,
        target_agent_id: Option<&str>,
        initial_agent_ids: &[String],
    ) -> Result<GroupView, String> {
        let mut initial_agents: Vec<(String, String, String)> = Vec::new();
        if group_kind == GroupKind::LocalChat {
            let rt = self.attached_runtime();
            for raw_id in initial_agent_ids {
                let aid = raw_id.trim();
                if aid.is_empty() {
                    continue;
                }
                if let Some(ref runtime) = rt {
                    if let Ok(cfg) = runtime.agents().get(aid) {
                        let aname = cfg.display_name().to_owned();
                        initial_agents.push((cfg.id, aname, cfg.description));
                    } else {
                        return Err(format!("本机未找到智能体 '{aid}'"));
                    }
                } else {
                    initial_agents.push((aid.to_owned(), aid.to_owned(), String::new()));
                }
            }
        } else if group_kind == GroupKind::StateMachine {
            if let Some(tid) = target_agent_id.map(str::trim).filter(|s| !s.is_empty()) {
                if let Some(rt) = self.attached_runtime() {
                    rt.agents()
                        .get(tid)
                        .map_err(|_| format!("未找到目标智能体 '{tid}'"))?;
                }
            }
        }
        let grp = self.local_store().create_group(
            name,
            description,
            group_kind,
            state_machine_kind,
            target_agent_id,
            &initial_agents,
        )?;
        {
            let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            if !grp.name.trim().is_empty() {
                guard
                    .group_names
                    .insert(grp.id.clone(), grp.name.trim().to_owned());
            }
            guard
                .persisted
                .read_seqs
                .insert(grp.id.clone(), grp.latest_seq);
            self.save_persisted(&guard.persisted);
        }
        self.emit_signal("updated", &grp.id, Some(grp.latest_seq));
        Ok(grp)
    }

    /// Synchronously reconciles E2EE keys and local agent registrations for all built-in
    /// same-account Mesh all-agents groups (`is_account_mesh_all = true`).
    pub async fn reconcile_account_mesh_all_groups(&self) {
        let lock_arc = {
            let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            guard.last_mesh_all_reconcile = Some(std::time::Instant::now());
            guard.mesh_all_reconcile_lock.clone()
        };
        let _guard = lock_arc.lock().await;
        self.reconcile_account_mesh_all_groups_locked().await;
    }

    pub(super) async fn reconcile_account_mesh_all_groups_locked(&self) {
        let Ok(hub) = self.hub().await else {
            return;
        };
        let Ok(resp) = hub.list_groups(None).await else {
            return;
        };
        let mesh_all_groups: Vec<GroupView> = resp
            .groups
            .into_iter()
            .filter(|g| g.is_account_mesh_all)
            .collect();
        if mesh_all_groups.is_empty() {
            return;
        }
        {
            let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            for g in &mesh_all_groups {
                guard.account_mesh_all_group_ids.insert(g.id.clone());
                if !g.name.trim().is_empty() {
                    guard
                        .group_names
                        .insert(g.id.clone(), g.name.trim().to_owned());
                }
            }
        }
        for grp in &mesh_all_groups {
            self.reconcile_account_mesh_all_key(&hub, grp).await;
            self.sync_local_agents_for_account_mesh_all(&hub, grp).await;
        }
    }

    pub(super) async fn scan_account_mesh_all_key_events(&self, hub: &HubClient, group_id: &str) {
        let need_full_scan = {
            let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            !guard.persisted.group_keys.contains_key(group_id)
                || !guard.key_history_scanned.contains(group_id)
        };
        if !need_full_scan {
            let _ = self.sync_group_incremental(group_id).await;
            return;
        }
        let mut cursor = 0i64;
        for _ in 0..20 {
            let Ok(mut page) = hub.pull_group_events(group_id, cursor, 200).await else {
                break;
            };
            let count = page.events.len();
            let last_seq = page.events.last().map(|e| e.seq).unwrap_or(cursor);
            self.process_e2ee_batch(hub, group_id, &mut page.events);
            if count == 0 || last_seq <= cursor || !page.has_more {
                break;
            }
            cursor = last_seq;
        }
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .key_history_scanned
            .insert(group_id.to_owned());
    }

    pub(super) async fn fetch_account_mesh_all_key_from_same_account_peers(
        &self,
        hub: &HubClient,
        group: &GroupView,
        members: &[GroupMemberView],
    ) -> Option<String> {
        let self_node_id = hub.node_id().to_string();
        let my_seed = hub.secret_key_bytes();
        let http = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(2))
            .timeout(Duration::from_secs(3))
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .ok()?;

        for member in members {
            if member.node_id == self_node_id
                || member.account_id != group.owner_account_id
                || !member.online
            {
                continue;
            }
            let Ok(Ok(tunnel)) = tokio::time::timeout(
                Duration::from_millis(2500),
                self.mesh.open_tunnel(&member.node_id),
            )
            .await
            else {
                continue;
            };
            let url = format!(
                "{}/api/mesh/rpc/groups/{}/key",
                tunnel.local_url.trim_end_matches('/'),
                group.id
            );
            let Ok(Ok(resp)) =
                tokio::time::timeout(Duration::from_millis(2500), http.get(&url).send()).await
            else {
                continue;
            };
            if !resp.status().is_success() {
                continue;
            }
            let Ok(body) = resp.json::<Value>().await else {
                continue;
            };
            let sender_node_id = body
                .get("sender_node_id")
                .and_then(Value::as_str)
                .unwrap_or(&member.node_id);
            let Some(envelope) = body.get("envelope") else {
                continue;
            };
            if let Ok(unwrapped) = unwrap_group_key_from_peer(
                &my_seed,
                &self_node_id,
                sender_node_id,
                &group.id,
                envelope,
            ) {
                return Some(unwrapped);
            }
        }
        None
    }

    pub(super) async fn reconcile_account_mesh_all_key(&self, hub: &HubClient, group: &GroupView) {
        let self_node_id = hub.node_id().to_string();
        self.scan_account_mesh_all_key_events(hub, &group.id).await;

        let members = hub
            .list_group_members(&group.id)
            .await
            .map(|r| r.members)
            .unwrap_or_default();

        let mut key_opt = self.group_key_for(&group.id);
        if key_opt.is_none() {
            if let Some(fetched) = self
                .fetch_account_mesh_all_key_from_same_account_peers(hub, group, &members)
                .await
            {
                if self.set_group_key(&group.id, &fetched).is_ok() {
                    key_opt = Some(fetched);
                }
            }
        }

        if key_opt.is_none() {
            let is_owner = self_node_id == group.owner_node_id;
            let still_no_events = match hub.pull_group_events(&group.id, 0, 5).await {
                Ok(mut page) => {
                    self.process_e2ee_batch(hub, &group.id, &mut page.events);
                    key_opt = self.group_key_for(&group.id);
                    page.latest_seq_l == 0 && page.events.is_empty()
                }
                Err(_) => false,
            };
            if key_opt.is_none() && (is_owner || still_no_events) {
                let fresh_key = generate_group_key_b64();
                if self.set_group_key(&group.id, &fresh_key).is_ok() {
                    key_opt = Some(fresh_key);
                }
            }
        }

        let Some(key_b64) = key_opt else {
            return;
        };
        let my_seed = hub.secret_key_bytes();
        let already_covered: HashSet<String> = self
            .inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .key_distributed_targets
            .get(&group.id)
            .cloned()
            .unwrap_or_default();

        for member in &members {
            if member.node_id == self_node_id
                || member.account_id != group.owner_account_id
                || already_covered.contains(&member.node_id)
            {
                continue;
            }
            if let Ok(mut key_payload) =
                wrap_group_key_for_peer(&my_seed, &member.node_id, &group.id, &key_b64)
            {
                if let Some(obj) = key_payload.as_object_mut() {
                    obj.insert("auto_mesh_all".to_owned(), Value::Bool(true));
                }
                if hub
                    .post_group_event(
                        &group.id,
                        &PostGroupEventRequest {
                            kind: EVENT_E2EE_KEY.to_owned(),
                            task_id: None,
                            body: String::new(),
                            payload: key_payload,
                            mentions: Vec::new(),
                            artifact: None,
                        },
                    )
                    .await
                    .is_ok()
                {
                    self.inner
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .key_distributed_targets
                        .entry(group.id.clone())
                        .or_default()
                        .insert(member.node_id.clone());
                }
            }
        }
    }

    /// Wraps this device's E2EE key for a verified same-account Mesh peer requesting
    /// `GET /api/mesh/rpc/groups/{group_id}/key`.
    pub async fn wrap_account_mesh_all_key_for_same_account_peer(
        &self,
        group_id: &str,
        peer_node_id: &str,
    ) -> Result<Value, String> {
        if is_local_group_id(group_id) {
            return Err("本地群聊不支持跨机密钥分发".to_owned());
        }
        let hub = self.hub().await?;
        let is_known_mesh_all = self
            .inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .account_mesh_all_group_ids
            .contains(group_id);
        let group = if is_known_mesh_all {
            None
        } else {
            let g = hub
                .get_group(group_id)
                .await
                .map_err(|e| format!("查询目标群失败：{e}"))?;
            if !g.is_account_mesh_all {
                return Err("仅支持为同账号组网全员群自动分发密钥".to_owned());
            }
            self.inner
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .account_mesh_all_group_ids
                .insert(group_id.to_owned());
            Some(g)
        };
        let _ = group;
        let key_b64 = self
            .group_key_for(group_id)
            .ok_or_else(|| "当前主机尚未持有该群的 E2EE 密钥".to_owned())?;
        let self_node_id = hub.node_id().to_string();
        let my_seed = hub.secret_key_bytes();
        let envelope = wrap_group_key_for_peer(&my_seed, peer_node_id, group_id, &key_b64)?;
        Ok(json!({
            "group_id": group_id,
            "sender_node_id": self_node_id,
            "envelope": envelope,
        }))
    }

    pub(super) async fn sync_local_agents_for_account_mesh_all(&self, hub: &HubClient, group: &GroupView) {
        let Some(rt) = self.attached_runtime() else {
            return;
        };
        let Ok(all_local) = rt.agents().list() else {
            return;
        };
        let self_node_id = hub.node_id().to_string();
        let eligible: HashMap<String, (String, String)> = all_local
            .into_iter()
            .filter(|a| {
                !crate::mesh_agents::is_governance_agent_id(&a.id)
                    && crate::mesh_agents::is_agent_mesh_shared(&self.config, &a.id)
            })
            .map(|a| {
                let name: String = a.display_name().trim().chars().take(80).collect();
                let resolved_name = if name.is_empty() { a.id.clone() } else { name };
                let role: String = a.description.trim().chars().take(120).collect();
                (a.id, (resolved_name, role))
            })
            .collect();

        let Ok(resp) = hub.list_group_agents(&group.id).await else {
            return;
        };
        let existing_self: HashMap<String, GroupAgentView> = resp
            .agents
            .iter()
            .filter(|a| a.node_id == self_node_id)
            .cloned()
            .map(|a| (a.agent_id.clone(), a))
            .collect();

        let mut changed = false;
        for (aid, (name, role)) in &eligible {
            match existing_self.get(aid) {
                None => {
                    if hub
                        .add_group_agent(
                            &group.id,
                            &AddGroupAgentRequest {
                                agent_id: aid.clone(),
                                agent_name: name.clone(),
                                nickname: None,
                                role: role.clone(),
                            },
                        )
                        .await
                        .is_ok()
                    {
                        changed = true;
                        self.invalidate_agent_prompt_caches(aid);
                    }
                }
                Some(cur) => {
                    if cur.agent_name != *name || cur.role != *role {
                        if hub
                            .update_group_agent(
                                &group.id,
                                &self_node_id,
                                aid,
                                &UpdateGroupAgentRequest {
                                    nickname: None,
                                    role: Some(role.clone()),
                                    agent_name: Some(name.clone()),
                                },
                            )
                            .await
                            .is_ok()
                        {
                            changed = true;
                        }
                    }
                }
            }
        }

        for old_id in existing_self.keys() {
            if !eligible.contains_key(old_id) {
                if hub
                    .remove_group_agent(&group.id, &self_node_id, old_id)
                    .await
                    .is_ok()
                {
                    changed = true;
                    self.invalidate_agent_prompt_caches(old_id);
                }
            }
        }

        if changed {
            let _ = self.list_agents(&group.id).await;
            self.emit_signal("updated", &group.id, None);
        }
    }

    pub fn spawn_account_mesh_all_reconcile(&self, force: bool) {
        self.spawn_account_mesh_all_reconcile_inner(force);
    }

    pub(super) fn spawn_account_mesh_all_reconcile_inner(&self, force: bool) {
        let lock_arc = {
            let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            if !force {
                if let Some(prev) = guard.last_mesh_all_reconcile {
                    if prev.elapsed() < Duration::from_secs(15) {
                        return;
                    }
                }
            }
            guard.last_mesh_all_reconcile = Some(std::time::Instant::now());
            guard.mesh_all_reconcile_lock.clone()
        };
        let mgr = self.clone();
        tokio::spawn(async move {
            let _guard = lock_arc.lock().await;
            mgr.reconcile_account_mesh_all_groups_locked().await;
        });
    }

}
