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
    pub async fn list_agents(&self, group_id: &str) -> Result<Vec<GroupAgentView>, String> {
        let group_name = self.resolve_group_name(group_id).await.unwrap_or_default();
        if is_local_group_id(group_id) {
            let dev = self.local_device_label().await;
            let agents = self.local_store().list_agents(group_id, &dev)?;
            if !is_state_machine_group_id(group_id) {
                let _ = self.enhanced_store().sync_group_memberships(
                    group_id,
                    &group_name,
                    LOCAL_NODE_ID,
                    &agents,
                );
            }
            return Ok(agents);
        }
        let hub = self.hub().await?;
        let self_node_id = hub.node_id().to_string();
        let resp = hub
            .list_group_agents(group_id)
            .await
            .map_err(|e| format!("查询群智能体列表失败：{e}"))?;
        let _ = self.enhanced_store().sync_group_memberships(
            group_id,
            &group_name,
            &self_node_id,
            &resp.agents,
        );
        Ok(resp.agents)
    }

    pub async fn add_agent(
        &self,
        group_id: &str,
        agent_id: &str,
        agent_name: Option<&str>,
        nickname: Option<&str>,
        role: Option<&str>,
    ) -> Result<GroupAgentView, String> {
        let clean_id = agent_id.trim();
        if clean_id.is_empty() {
            return Err("agent_id 不能为空".into());
        }
        if clean_id.starts_with("triad:") {
            return Err("不允许手动添加状态机内部角色标识".to_owned());
        }
        let mut resolved_name = agent_name.unwrap_or("").trim().to_owned();
        let mut resolved_role = role.unwrap_or("").trim().to_owned();
        let clean_nick: Option<String> = nickname
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| s.chars().take(60).collect());
        if let Some(rt) = self.attached_runtime() {
            let cfg = rt
                .agents()
                .get(clean_id)
                .map_err(|_| format!("本机未找到智能体 '{clean_id}'"))?;
            if resolved_name.is_empty() {
                resolved_name = cfg.display_name().to_owned();
            }
            if resolved_role.is_empty() {
                resolved_role = cfg.description.clone();
            }
        }
        if resolved_name.is_empty() {
            resolved_name = clean_id.to_owned();
        }
        let group_name = self.resolve_group_name(group_id).await.unwrap_or_default();
        let added = if is_local_group_id(group_id) {
            let dev = self.local_device_label().await;
            self.local_store().add_agent(
                group_id,
                clean_id,
                &resolved_name,
                clean_nick.as_deref(),
                &resolved_role,
                &dev,
            )?
        } else {
            let hub = self.hub().await?;
            hub.add_group_agent(
                group_id,
                &AddGroupAgentRequest {
                    agent_id: clean_id.to_owned(),
                    agent_name: resolved_name,
                    nickname: clean_nick,
                    role: resolved_role,
                },
            )
            .await
            .map_err(|e| format!("添加群智能体失败：{e}"))?
        };
        if !is_state_machine_group_id(group_id) {
            let _ = self
                .enhanced_store()
                .upsert_membership(&CachedMembershipRow {
                    group_id: group_id.to_owned(),
                    group_name,
                    agent_id: added.agent_id.clone(),
                    nickname: added.nickname.clone(),
                    role: added.role.clone(),
                    updated_at: Utc::now().to_rfc3339(),
                });
            self.invalidate_agent_prompt_caches(&added.agent_id);
        }
        self.emit_signal("updated", group_id, None);
        Ok(added)
    }

    pub async fn update_agent(
        &self,
        group_id: &str,
        node_id: &str,
        agent_id: &str,
        nickname: Option<&str>,
        role: Option<&str>,
        agent_name: Option<&str>,
    ) -> Result<GroupAgentView, String> {
        let clean_id = agent_id.trim();
        if clean_id.is_empty() {
            return Err("agent_id 不能为空".into());
        }
        let clean_nick: Option<String> = nickname.map(|s| s.trim().chars().take(60).collect());
        let clean_role: Option<String> = role.map(|s| s.trim().chars().take(120).collect());
        let clean_name: Option<String> = agent_name.map(|s| s.trim().chars().take(80).collect());
        let group_name = self.resolve_group_name(group_id).await.unwrap_or_default();

        let (updated, is_local_owner) = if is_local_group_id(group_id) {
            if !node_id.trim().is_empty() && node_id.trim() != LOCAL_NODE_ID {
                return Err("本地群聊不支持修改远端设备智能体".to_owned());
            }
            let dev = self.local_device_label().await;
            let row = self.local_store().update_agent(
                group_id,
                clean_id,
                clean_nick.as_deref(),
                clean_role.as_deref(),
                clean_name.as_deref(),
                &dev,
            )?;
            (row, true)
        } else {
            let hub = self.hub().await?;
            let target_node = if node_id.trim().is_empty() {
                hub.node_id().to_string()
            } else {
                node_id.trim().to_owned()
            };
            let row = hub
                .update_group_agent(
                    group_id,
                    &target_node,
                    clean_id,
                    &UpdateGroupAgentRequest {
                        nickname: clean_nick,
                        role: clean_role,
                        agent_name: clean_name,
                    },
                )
                .await
                .map_err(|e| format!("更新群智能体信息失败：{e}"))?;
            let is_mine = row.node_id == hub.node_id().to_string();
            (row, is_mine)
        };

        if is_local_owner && !is_state_machine_group_id(group_id) {
            let _ = self
                .enhanced_store()
                .upsert_membership(&CachedMembershipRow {
                    group_id: group_id.to_owned(),
                    group_name,
                    agent_id: updated.agent_id.clone(),
                    nickname: updated.nickname.clone(),
                    role: updated.role.clone(),
                    updated_at: Utc::now().to_rfc3339(),
                });
            self.invalidate_agent_prompt_caches(&updated.agent_id);
        }
        self.emit_signal("updated", group_id, None);
        Ok(updated)
    }

    pub async fn remove_agent(
        &self,
        group_id: &str,
        node_id: &str,
        agent_id: &str,
    ) -> Result<(), String> {
        if is_local_group_id(group_id) {
            self.local_store().remove_agent(group_id, agent_id)?;
            let _ = self.enhanced_store().remove_membership(group_id, agent_id);
            self.invalidate_agent_prompt_caches(agent_id);
            self.emit_signal("updated", group_id, None);
            return Ok(());
        }
        let hub = self.hub().await?;
        let is_mine = node_id == hub.node_id().to_string();
        hub.remove_group_agent(group_id, node_id, agent_id)
            .await
            .map_err(|e| format!("移出群智能体失败：{e}"))?;
        if is_mine {
            let _ = self.enhanced_store().remove_membership(group_id, agent_id);
            self.invalidate_agent_prompt_caches(agent_id);
        }
        self.emit_signal("updated", group_id, None);
        Ok(())
    }

    pub fn groups_for_agent_sync(&self, agent_id: &str) -> Vec<JoinedLocalGroupInfo> {
        let mut out = self
            .local_store()
            .list_groups_for_agent(agent_id)
            .unwrap_or_default();
        let mut seen: HashSet<String> = out.iter().map(|g| g.group_id.clone()).collect();
        let cached_names = {
            let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            guard.group_names.clone()
        };
        if let Ok(rows) = self.enhanced_store().list_memberships_for_agent(agent_id) {
            for row in rows {
                if is_state_machine_group_id(&row.group_id) || !seen.insert(row.group_id.clone()) {
                    continue;
                }
                let group_name = if row.group_name.trim().is_empty() {
                    cached_names
                        .get(&row.group_id)
                        .cloned()
                        .unwrap_or_else(|| row.group_id.clone())
                } else {
                    row.group_name
                };
                out.push(JoinedLocalGroupInfo {
                    group_id: row.group_id.clone(),
                    group_name,
                    group_kind: if is_local_group_id(&row.group_id) {
                        GroupKind::LocalChat
                    } else {
                        GroupKind::MeshE2ee
                    },
                    agent_id: row.agent_id,
                    nickname: row.nickname,
                    role: row.role,
                });
            }
        }
        out
    }

    pub fn resolve_agent_group_display_name(
        &self,
        group_id: &str,
        agent_id: &str,
        fallback: &str,
    ) -> String {
        if let Some(joined) = self
            .groups_for_agent_sync(agent_id)
            .into_iter()
            .find(|g| g.group_id == group_id)
        {
            if let Some(nick) = joined
                .nickname
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                return nick.to_owned();
            }
        }
        let fb = fallback.trim();
        if !fb.is_empty() {
            return fb.to_owned();
        }
        agent_id.to_owned()
    }

    pub async fn get_agent_settings_with_cursor(
        &self,
        group_id: &str,
        agent_id: &str,
    ) -> Result<GroupAgentSettingsWithCursor, String> {
        let store = self.enhanced_store();
        let settings = store.get_agent_settings(group_id, agent_id)?;
        let cursor = store.get_cursor(group_id, agent_id)?;
        Ok(GroupAgentSettingsWithCursor { settings, cursor })
    }

    pub async fn put_agent_settings(
        &self,
        group_id: &str,
        agent_id: &str,
        settings: GroupAgentSettings,
    ) -> Result<GroupAgentSettingsWithCursor, String> {
        if is_state_machine_group_id(group_id) {
            return Err("状态机协作群不支持自定义订阅配置".to_owned());
        }
        let store = self.enhanced_store();
        let saved = store.put_agent_settings(group_id, agent_id, settings)?;
        let cursor = store.get_cursor(group_id, agent_id)?;
        self.invalidate_agent_prompt_caches(agent_id);
        self.emit_signal("updated", group_id, None);
        Ok(GroupAgentSettingsWithCursor {
            settings: saved,
            cursor,
        })
    }

    pub async fn list_group_agent_settings_with_cursors(
        &self,
        group_id: &str,
    ) -> Result<Vec<GroupAgentSettingsWithCursor>, String> {
        let self_node_id = self.effective_self_node_id_for_group(group_id).await?;
        let agents = self.list_agents(group_id).await?;
        let store = self.enhanced_store();
        let mut out = Vec::new();
        for a in agents {
            if a.node_id == self_node_id {
                let settings = store.get_agent_settings(group_id, &a.agent_id)?;
                let cursor = store.get_cursor(group_id, &a.agent_id)?;
                out.push(GroupAgentSettingsWithCursor { settings, cursor });
            }
        }
        Ok(out)
    }

    /// Legacy name preserved for compatibility; routes through [`spawn_agent_trigger_dispatch`].
    pub fn spawn_agent_mention_dispatch(
        &self,
        group_id: String,
        trigger_seq: i64,
        hinted_agent: Option<String>,
    ) {
        self.spawn_agent_trigger_dispatch(group_id, trigger_seq, hinted_agent);
    }

    /// Evaluates an incoming group event at `trigger_seq` against all local agents'
    /// mention/reply/subscription rules and enqueues turns when matched.
    pub fn spawn_agent_trigger_dispatch(
        &self,
        group_id: String,
        trigger_seq: i64,
        hinted_agent: Option<String>,
    ) {
        let mgr = self.clone();
        tokio::spawn(async move {
            mgr.dispatch_agent_triggers(&group_id, trigger_seq, hinted_agent.as_deref())
                .await;
        });
    }

    pub(super) fn is_shutting_down(&self) -> bool {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .shutting_down
    }

    pub(super) fn upsert_pending_locked(persisted: &mut PersistedGroupState, pending: PendingAgentTurn) {
        if let Some(existing) = persisted.pending_agent_turns.iter_mut().find(|p| {
            p.group_id == pending.group_id
                && p.agent_id == pending.agent_id
                && p.trigger_seq == pending.trigger_seq
        }) {
            *existing = pending;
        } else {
            persisted.pending_agent_turns.push(pending);
        }
    }

    pub(super) fn upsert_failed_locked(persisted: &mut PersistedGroupState, failed: FailedAgentTurn) {
        persisted
            .failed_agent_turns
            .retain(|f| !is_failed_expired(f));
        if let Some(existing) = persisted.failed_agent_turns.iter_mut().find(|f| {
            f.group_id == failed.group_id
                && f.agent_id == failed.agent_id
                && f.trigger_seq == failed.trigger_seq
        }) {
            *existing = failed;
        } else {
            persisted.failed_agent_turns.push(failed);
        }
        if persisted.failed_agent_turns.len() > MAX_FAILED_TURNS_STORED {
            let drop_count = persisted.failed_agent_turns.len() - MAX_FAILED_TURNS_STORED;
            persisted.failed_agent_turns.drain(0..drop_count);
        }
    }

    pub(super) fn remove_pending_turn(&self, group_id: &str, agent_id: &str, trigger_seq: i64) {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let before = guard.persisted.pending_agent_turns.len();
        guard.persisted.pending_agent_turns.retain(|p| {
            !(p.group_id == group_id && p.agent_id == agent_id && p.trigger_seq == trigger_seq)
        });
        if guard.persisted.pending_agent_turns.len() != before {
            self.save_persisted(&guard.persisted);
        }
    }

    pub(super) fn clear_pending_and_failed_turn(&self, group_id: &str, agent_id: &str, trigger_seq: i64) {
        let seen_key = format!("{group_id}:{agent_id}");
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let p_before = guard.persisted.pending_agent_turns.len();
        guard.persisted.pending_agent_turns.retain(|p| {
            !(p.group_id == group_id && p.agent_id == agent_id && p.trigger_seq == trigger_seq)
        });
        let f_before = guard.persisted.failed_agent_turns.len();
        guard.persisted.failed_agent_turns.retain(|f| {
            !(f.group_id == group_id && f.agent_id == agent_id && f.trigger_seq == trigger_seq)
        });
        let prev = guard
            .persisted
            .agent_seen_seqs
            .get(&seen_key)
            .copied()
            .unwrap_or(0);
        let seen_changed = trigger_seq > prev;
        if seen_changed {
            guard
                .persisted
                .agent_seen_seqs
                .insert(seen_key, trigger_seq);
        }
        if guard.persisted.pending_agent_turns.len() != p_before
            || guard.persisted.failed_agent_turns.len() != f_before
            || seen_changed
        {
            self.save_persisted(&guard.persisted);
        }
    }

    pub(super) fn clear_batch_pending_and_failed_turns(&self, group_id: &str, agent_id: &str, seqs: &[i64]) {
        if seqs.is_empty() {
            return;
        }
        let max_seq = *seqs.iter().max().unwrap_or(&0);
        let seen_key = format!("{group_id}:{agent_id}");
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let p_before = guard.persisted.pending_agent_turns.len();
        guard.persisted.pending_agent_turns.retain(|p| {
            !(p.group_id == group_id && p.agent_id == agent_id && seqs.contains(&p.trigger_seq))
        });
        let f_before = guard.persisted.failed_agent_turns.len();
        guard.persisted.failed_agent_turns.retain(|f| {
            !(f.group_id == group_id && f.agent_id == agent_id && seqs.contains(&f.trigger_seq))
        });
        let prev = guard
            .persisted
            .agent_seen_seqs
            .get(&seen_key)
            .copied()
            .unwrap_or(0);
        let seen_changed = max_seq > prev;
        if seen_changed {
            guard.persisted.agent_seen_seqs.insert(seen_key, max_seq);
        }
        if guard.persisted.pending_agent_turns.len() != p_before
            || guard.persisted.failed_agent_turns.len() != f_before
            || seen_changed
        {
            self.save_persisted(&guard.persisted);
        }
    }

    pub(super) fn update_batch_pending_state(
        &self,
        group_id: &str,
        agent_id: &str,
        seqs: &[i64],
        attempts: u32,
        last_error: Option<String>,
    ) {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let mut changed = false;
        for p in guard.persisted.pending_agent_turns.iter_mut() {
            if p.group_id == group_id && p.agent_id == agent_id && seqs.contains(&p.trigger_seq) {
                p.attempts = attempts;
                p.last_error = last_error.clone();
                changed = true;
            }
        }
        if changed {
            self.save_persisted(&guard.persisted);
        }
    }

    pub(super) async fn fetch_events_around(
        &self,
        group_id: &str,
        trigger_seq: i64,
    ) -> Result<GroupEventsPage, String> {
        self.list_events_readonly(group_id, (trigger_seq - 25).max(0), 200)
            .await
    }

    pub(super) async fn post_event_with_retry(
        &self,
        group_id: &str,
        req: &PostGroupEventRequest,
    ) -> Result<GroupEventView, String> {
        let max_attempts = POST_EVENT_RETRY_BACKOFF_SECS.len() + 1;
        let mut last_err = String::new();
        let mut stop_rx = self.turn_stop_tx.subscribe();
        for attempt in 1..=max_attempts {
            // Agent replies and failure notices must NOT mark the group as read for the human user.
            match self.post_event_internal(group_id, req, false, true).await {
                Ok(ev) => return Ok(ev),
                Err(err) => {
                    last_err = err;
                    if attempt >= max_attempts || self.is_shutting_down() {
                        break;
                    }
                    let delay = POST_EVENT_RETRY_BACKOFF_SECS[attempt - 1];
                    tokio::select! {
                        changed = stop_rx.changed() => {
                            if changed.is_err() || *stop_rx.borrow() || self.is_shutting_down() {
                                break;
                            }
                        }
                        _ = tokio::time::sleep(Duration::from_secs(delay)) => {}
                    }
                }
            }
        }
        Err(last_err)
    }

    pub(super) async fn record_batch_failure(&self, batch: &[PendingAgentTurn], short_err: &str) {
        let Some(last) = batch.last() else {
            return;
        };
        let trigger_seqs: Vec<i64> = batch.iter().map(|p| p.trigger_seq).collect();
        let any_must_reply = batch.iter().any(|p| p.must_reply);
        tracing::warn!(
            group_id = %last.group_id,
            agent_id = %last.agent_id,
            trigger_seq = last.trigger_seq,
            attempts = last.attempts,
            must_reply = any_must_reply,
            error = %short_err,
            "group agent turn failed"
        );
        let failed = FailedAgentTurn {
            group_id: last.group_id.clone(),
            agent_id: last.agent_id.clone(),
            agent_name: last.agent_name.clone(),
            trigger_seq: last.trigger_seq,
            error: short_err.to_owned(),
            attempts: last.attempts,
            failed_at: Utc::now().to_rfc3339(),
        };
        {
            let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            guard.persisted.pending_agent_turns.retain(|p| {
                !(p.group_id == last.group_id
                    && p.agent_id == last.agent_id
                    && trigger_seqs.contains(&p.trigger_seq))
            });
            Self::upsert_failed_locked(&mut guard.persisted, failed);
            self.save_persisted(&guard.persisted);
        }

        if !any_must_reply {
            return;
        }

        self.emit_agent_turn_failed(
            &last.group_id,
            last.trigger_seq,
            &last.agent_id,
            &last.agent_name,
            short_err,
        );

        let notice_body =
            format!("⚠️ 本次回复处理失败：{short_err}\n\n可点击「重试」或重新 @ 我再试一次。");
        let _ = self
            .post_event_with_retry(
                &last.group_id,
                &PostGroupEventRequest {
                    kind: EVENT_MESSAGE.to_owned(),
                    task_id: None,
                    body: notice_body,
                    payload: json!({
                        "sender_type": "agent",
                        "sender_agent_id": last.agent_id,
                        "sender_agent_name": last.agent_name,
                        "sender_agent_nickname": last.agent_name,
                        "reply_to_seq": last.trigger_seq,
                        "turn_status": "failed",
                        "error": short_err,
                        "attempts": last.attempts,
                    }),
                    mentions: Vec::new(),
                    artifact: None,
                },
            )
            .await;
    }


    pub async fn recover_pending_agent_turns(&self) -> usize {
        let Some(runtime) = self.attached_runtime() else {
            return 0;
        };
        let hub_node_id = self.hub().await.ok().map(|h| h.node_id().to_string());

        let candidates = {
            let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            if guard.shutting_down {
                return 0;
            }
            let before = guard.persisted.pending_agent_turns.len();
            guard
                .persisted
                .pending_agent_turns
                .retain(|p| !is_pending_expired(p) && p.attempts < MAX_AUTO_ATTEMPTS);
            if guard.persisted.pending_agent_turns.len() != before {
                self.save_persisted(&guard.persisted);
            }
            guard.persisted.pending_agent_turns.clone()
        };

        if candidates.is_empty() {
            return 0;
        }

        let mut agents_by_group: HashMap<String, Vec<GroupAgentView>> = HashMap::new();
        let mut recovered = 0usize;

        for pending in candidates {
            if self.is_shutting_down() {
                break;
            }
            let self_node_id = if is_local_group_id(&pending.group_id) {
                LOCAL_NODE_ID.to_owned()
            } else if let Some(ref nid) = hub_node_id {
                nid.clone()
            } else {
                continue;
            };
            let Ok(page) = self
                .fetch_events_around(&pending.group_id, pending.trigger_seq)
                .await
            else {
                continue;
            };
            if !page.events.iter().any(|e| e.seq == pending.trigger_seq) {
                self.remove_pending_turn(&pending.group_id, &pending.agent_id, pending.trigger_seq);
                continue;
            }
            if !pending.force
                && already_has_successful_agent_reply(
                    &page.events,
                    &self_node_id,
                    &pending.agent_id,
                    pending.trigger_seq,
                )
            {
                self.clear_pending_and_failed_turn(
                    &pending.group_id,
                    &pending.agent_id,
                    pending.trigger_seq,
                );
                continue;
            }
            let group_agents = if let Some(cached) = agents_by_group.get(&pending.group_id) {
                cached
            } else {
                match self.list_agents(&pending.group_id).await {
                    Ok(list) => {
                        agents_by_group.insert(pending.group_id.clone(), list);
                        agents_by_group.get(&pending.group_id).unwrap()
                    }
                    Err(_) => continue,
                }
            };
            let still_in_group = group_agents
                .iter()
                .any(|a| a.node_id == self_node_id && a.agent_id == pending.agent_id);
            let still_in_runtime = runtime.agents().get(&pending.agent_id).is_ok();
            if !still_in_group || !still_in_runtime {
                self.remove_pending_turn(&pending.group_id, &pending.agent_id, pending.trigger_seq);
                continue;
            }
            tracing::info!(
                group_id = %pending.group_id,
                agent_id = %pending.agent_id,
                trigger_seq = pending.trigger_seq,
                attempts = pending.attempts,
                "recovering interrupted group @agent turn after startup"
            );
            self.enqueue_and_spawn_agent_turn(pending);
            recovered += 1;
        }
        recovered
    }

    pub async fn retry_agent_mention(
        &self,
        group_id: &str,
        trigger_seq: i64,
        agent_id: Option<&str>,
    ) -> Result<(i64, Vec<String>), String> {
        let runtime = self
            .attached_runtime()
            .ok_or_else(|| "运行时未就绪，无法重试智能体回复".to_owned())?;
        let self_node_id = self.effective_self_node_id_for_group(group_id).await?;

        let page = self.fetch_events_around(group_id, trigger_seq).await?;
        let ev = page
            .events
            .iter()
            .find(|e| e.seq == trigger_seq)
            .ok_or_else(|| format!("未找到消息 #{trigger_seq}"))?;

        let explicit_agent = agent_id.map(str::trim).filter(|s| !s.is_empty());
        let (target_seq, resolved_hint, target_page_holder): (
            i64,
            Option<String>,
            Option<GroupEventsPage>,
        ) = if ev.payload.get("sender_type").and_then(Value::as_str) == Some("agent") {
            let turn_status = ev.payload.get("turn_status").and_then(Value::as_str);
            let reply_seq = ev
                .payload
                .get("reply_to_seq")
                .and_then(Value::as_i64)
                .filter(|&s| s > 0);
            let sender_aid = ev
                .payload
                .get("sender_agent_id")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned);
            if turn_status == Some("failed") {
                if let Some(orig_seq) = reply_seq {
                    let holder = if page.events.iter().any(|e| e.seq == orig_seq) {
                        None
                    } else {
                        Some(self.fetch_events_around(group_id, orig_seq).await?)
                    };
                    (
                        orig_seq,
                        explicit_agent.map(str::to_owned).or(sender_aid),
                        holder,
                    )
                } else {
                    return Err("该失败通知缺少原触发消息引用，请重新 @ 智能体".to_owned());
                }
            } else {
                return Err("只能对用户消息或失败的智能体回复执行重试".to_owned());
            }
        } else {
            (trigger_seq, explicit_agent.map(str::to_owned), None)
        };

        let target_events = match target_page_holder.as_ref() {
            Some(h) => &h.events,
            None => &page.events,
        };
        let target_ev = target_events
            .iter()
            .find(|e| e.seq == target_seq)
            .ok_or_else(|| format!("未找到原触发消息 #{target_seq}"))?;
        if target_ev.kind != EVENT_MESSAGE
            || target_ev.payload.get("sender_type").and_then(Value::as_str) == Some("agent")
        {
            return Err("只能对包含本机智能体 @ 提及的用户消息或失败回复进行重试".to_owned());
        }

        let mut candidate_ids: Vec<String> = if let Some(aid) = resolved_hint {
            vec![aid]
        } else {
            target_ev
                .mentions
                .iter()
                .filter(|m| m.node_id == self_node_id)
                .filter_map(|m| {
                    m.agent_id
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                })
                .map(str::to_owned)
                .collect()
        };
        candidate_ids.sort();
        candidate_ids.dedup();
        if candidate_ids.is_empty() {
            return Err("该消息未提及本机的任何群智能体".to_owned());
        }

        let group_agents = self.list_agents(group_id).await?;
        let mut to_dispatch: Vec<PendingAgentTurn> = Vec::new();
        for aid in &candidate_ids {
            let Some(ga) = group_agents
                .iter()
                .find(|a| a.node_id == self_node_id && a.agent_id == *aid)
            else {
                if explicit_agent.is_some() {
                    return Err(format!("智能体 '{aid}' 不在当前群中或不属于本机"));
                }
                continue;
            };
            let agent_cfg = match runtime.agents().get(aid) {
                Ok(cfg) => cfg,
                Err(_) => {
                    if explicit_agent.is_some() {
                        return Err(format!("本机未找到智能体 '{aid}'"));
                    }
                    continue;
                }
            };
            let cursor = self
                .enhanced_store()
                .get_cursor(group_id, aid)
                .unwrap_or_default();
            let prev_seen = if cursor.delivered_seq > 0 && cursor.delivered_seq < target_seq {
                cursor.delivered_seq
            } else {
                (target_seq - 5).max(0)
            };
            let display_name = ga.display_name().to_owned();
            let actor = crate::group_logic::actor_key(&self_node_id, aid);
            to_dispatch.push(PendingAgentTurn {
                group_id: group_id.to_owned(),
                node_id: None,
                agent_id: aid.clone(),
                agent_name: if display_name.is_empty() {
                    agent_cfg.display_name().to_owned()
                } else {
                    display_name
                },
                trigger_seq: target_seq,
                prev_seen,
                attempts: 0,
                force: true,
                created_at: Utc::now().to_rfc3339(),
                last_error: None,
                must_reply: true,
                trigger_reasons: vec!["manual_retry".to_owned()],
                chain_depth: 1,
                chain_actors: vec![actor],
                search_count: None,
                tool_count: None,
                active_tool: None,
                tool_preview: None,
                started_at: None,
            });
        }

        if to_dispatch.is_empty() {
            return Err("该消息提及的本机智能体已不在群内或未就绪".to_owned());
        }

        let mut retried_ids = Vec::with_capacity(to_dispatch.len());
        for pending in to_dispatch {
            retried_ids.push(pending.agent_id.clone());
            {
                let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
                guard.persisted.failed_agent_turns.retain(|f| {
                    !(f.group_id == pending.group_id
                        && f.agent_id == pending.agent_id
                        && f.trigger_seq == pending.trigger_seq)
                });
                self.save_persisted(&guard.persisted);
            }
            self.enqueue_and_spawn_agent_turn(pending);
        }
        self.emit_signal("updated", group_id, Some(target_seq));
        Ok((target_seq, retried_ids))
    }

    pub(super) async fn load_single_group_event(&self, group_id: &str, seq: i64) -> Option<GroupEventView> {
        if seq <= 0 {
            return None;
        }
        if is_local_group_id(group_id) {
            return self
                .local_store()
                .list_events_by_seqs(group_id, &[seq])
                .ok()
                .and_then(|v| v.into_iter().find(|e| e.seq == seq));
        }
        if let Ok(cached) = self
            .enhanced_store()
            .list_cached_events_by_seqs(group_id, &[seq])
        {
            if let Some(found) = cached.into_iter().find(|e| e.seq == seq) {
                return Some(found);
            }
        }
        let _ = self.sync_group_incremental(group_id).await;
        if let Ok(cached) = self
            .enhanced_store()
            .list_cached_events_by_seqs(group_id, &[seq])
        {
            if let Some(found) = cached.into_iter().find(|e| e.seq == seq) {
                return Some(found);
            }
        }
        self.list_events_page_readonly(group_id, (seq - 1).max(0), Some(seq + 1), 10)
            .await
            .ok()
            .and_then(|p| p.events.into_iter().find(|e| e.seq == seq))
    }

    pub(super) async fn dispatch_agent_triggers(
        &self,
        group_id: &str,
        trigger_seq: i64,
        _hinted_agent: Option<&str>,
    ) {
        if is_state_machine_group_id(group_id) {
            return;
        }
        let Some(runtime) = self.attached_runtime() else {
            return;
        };
        let Ok(self_node_id) = self.effective_self_node_id_for_group(group_id).await else {
            return;
        };
        let Some(trigger_ev) = self.load_single_group_event(group_id, trigger_seq).await else {
            return;
        };
        if trigger_ev.kind != EVENT_MESSAGE
            || event_is_failed_turn(&trigger_ev)
            || event_is_e2ee_unreadable(&trigger_ev)
        {
            return;
        }

        let reply_target_agent = match event_reply_to_seq(&trigger_ev) {
            Some(rseq) if rseq > 0 => {
                self.load_single_group_event(group_id, rseq)
                    .await
                    .and_then(|quoted| {
                        if event_sender_is_agent(&quoted) {
                            let aid = event_sender_agent_id(&quoted)?.to_owned();
                            Some((quoted.sender_node_id, aid))
                        } else {
                            None
                        }
                    })
            }
            _ => None,
        };

        let Ok(group_agents) = self.list_agents(group_id).await else {
            return;
        };
        let group_policy = self.policy_for(group_id);
        let now = Utc::now();

        for ga in &group_agents {
            if ga.node_id != self_node_id || ga.agent_id.starts_with("triad:") {
                continue;
            }
            let Ok(agent_cfg) = runtime.agents().get(&ga.agent_id) else {
                continue;
            };
            if agent_cfg.is_archived() {
                continue;
            }
            let settings = self
                .enhanced_store()
                .get_agent_settings(group_id, &ga.agent_id)
                .unwrap_or_else(|_| GroupAgentSettings::default_for(group_id, &ga.agent_id));
            let cursor = self
                .enhanced_store()
                .get_cursor(group_id, &ga.agent_id)
                .unwrap_or_default();
            if trigger_seq <= cursor.delivered_seq {
                continue;
            }

            let reply_target_is_me = reply_target_agent
                .as_ref()
                .is_some_and(|(rn, ra)| rn == &self_node_id && ra == &ga.agent_id);
            let eval = evaluate_agent_trigger(
                &trigger_ev,
                &self_node_id,
                &ga.agent_id,
                &settings,
                &cursor,
                &group_policy,
                reply_target_is_me,
                now,
            );
            if !eval.should_trigger {
                continue;
            }

            let has_direct_mention = eval.trigger_reasons.iter().any(|r| r == "mention:@me");
            if !has_direct_mention {
                match self
                    .enhanced_store()
                    .try_consume_wake_quota(group_id, &ga.agent_id)
                {
                    Ok(true) => {}
                    _ => continue,
                }
            }

            let disp = ga.display_name();
            let display_name = if !disp.trim().is_empty() {
                disp.to_owned()
            } else {
                agent_cfg.display_name().to_owned()
            };

            let pending_opt = {
                let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
                let already_queued = guard.persisted.pending_agent_turns.iter().any(|p| {
                    p.group_id == group_id
                        && p.agent_id == ga.agent_id
                        && p.trigger_seq == trigger_seq
                });
                if already_queued {
                    None
                } else {
                    guard.persisted.failed_agent_turns.retain(|f| {
                        !(f.group_id == group_id
                            && f.agent_id == ga.agent_id
                            && f.trigger_seq == trigger_seq)
                    });
                    let pending = PendingAgentTurn {
                        group_id: group_id.to_owned(),
                        node_id: None,
                        agent_id: ga.agent_id.clone(),
                        agent_name: display_name,
                        trigger_seq,
                        prev_seen: cursor.delivered_seq,
                        attempts: 0,
                        force: false,
                        created_at: Utc::now().to_rfc3339(),
                        last_error: None,
                        must_reply: eval.must_reply,
                        trigger_reasons: eval.trigger_reasons,
                        chain_depth: eval.next_chain_depth,
                        chain_actors: eval.next_chain_actors,
                        search_count: None,
                        tool_count: None,
                        active_tool: None,
                        tool_preview: None,
                        started_at: None,
                    };
                    Self::upsert_pending_locked(&mut guard.persisted, pending.clone());
                    self.save_persisted(&guard.persisted);
                    Some(pending)
                }
            };
            if let Some(pending) = pending_opt {
                self.enqueue_and_spawn_agent_turn(pending);
            }
        }
    }

}
