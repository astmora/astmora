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
    pub async fn create_group(&self, req: &CreateGroupRequest) -> Result<GroupView, String> {
        let hub = self.hub().await?;
        let grp = hub
            .create_group(req)
            .await
            .map_err(|e| format!("创建协作群失败：{e}"))?;
        let is_open_public =
            grp.visibility == astmora_mesh::proto::GroupVisibility::Public && !grp.require_approval;
        {
            let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            if !is_open_public {
                guard
                    .persisted
                    .group_keys
                    .entry(grp.id.clone())
                    .or_insert_with(generate_group_key_b64);
            }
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
        let _ = self.mesh.sync_authorizations().await;
        self.emit_signal("updated", &grp.id, Some(grp.latest_seq));
        Ok(grp)
    }

    pub async fn export_group_invite(&self, group_id: &str) -> Result<GroupInviteView, String> {
        if is_local_group_id(group_id) {
            return Err("本地群聊与状态机协作群仅限本机访问，不支持生成跨端邀请链接".to_owned());
        }
        let hub = self.hub().await?;
        let grp = hub
            .get_group(group_id)
            .await
            .map_err(|e| format!("获取群信息失败：{e}"))?;
        let hub_url = hub.hub_url().to_string().trim_end_matches('/').to_owned();
        let key_opt = self.group_key_for(group_id);
        let mut uri =
            Url::parse("astmora://group-invite").map_err(|e| format!("生成群邀请链接失败：{e}"))?;
        {
            let mut pairs = uri.query_pairs_mut();
            pairs.append_pair("group", &grp.id);
            pairs.append_pair("name", &grp.name);
            pairs.append_pair("hub", &hub_url);
            if let Some(ref key) = key_opt {
                pairs.append_pair("key", key);
            }
        }
        let invite_uri = uri.to_string();
        let qr_svg = QrCode::new(invite_uri.as_bytes())
            .map(|code| {
                code.render::<svg::Color<'_>>()
                    .min_dimensions(180, 180)
                    .dark_color(svg::Color("#111827"))
                    .light_color(svg::Color("#ffffff"))
                    .build()
            })
            .unwrap_or_default();
        Ok(GroupInviteView {
            group_id: grp.id,
            group_name: grp.name,
            hub_url,
            has_key: key_opt.is_some(),
            invite_uri,
            qr_svg,
        })
    }

    pub async fn join_by_invite(
        &self,
        uri_or_id: &str,
        message: &str,
    ) -> Result<JoinInviteOutcome, String> {
        let (group_id, key_opt) = parse_group_invite_input(uri_or_id)?;
        let mut key_imported = false;
        if let Some(ref key_b64) = key_opt {
            self.set_group_key(&group_id, key_b64)?;
            key_imported = true;
        }
        let hub = self.hub().await?;
        match hub.request_join_group(&group_id, message).await {
            Ok(jr) => {
                let _ = self.mesh.sync_authorizations().await;
                self.emit_signal("updated", &group_id, None);
                Ok(JoinInviteOutcome {
                    group_id,
                    key_imported,
                    already_member: false,
                    join_request: Some(jr),
                })
            }
            Err(astmora_mesh::HubClientError::Api {
                status: reqwest::StatusCode::CONFLICT,
                ..
            }) => {
                self.emit_signal("updated", &group_id, None);
                Ok(JoinInviteOutcome {
                    group_id,
                    key_imported,
                    already_member: true,
                    join_request: None,
                })
            }
            Err(e) => Err(format!("加入群聊失败：{e}")),
        }
    }

    pub(super) fn assemble_events_page(
        &self,
        group_id: &str,
        self_node_id: String,
        self_device_name: String,
        has_key: Option<bool>,
        latest_seq: i64,
        has_more: bool,
        events: Vec<GroupEventView>,
    ) -> GroupEventsPage {
        let (has_key_resolved, read_seq, failed_turns, pending_turns, background_tasks) = {
            let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            let resolved_key =
                has_key.unwrap_or_else(|| guard.persisted.group_keys.contains_key(group_id));
            let read_seq = guard
                .persisted
                .read_seqs
                .get(group_id)
                .copied()
                .unwrap_or(0);
            let failed_turns = guard
                .persisted
                .failed_agent_turns
                .iter()
                .filter(|f| f.group_id == group_id && !is_failed_expired(f))
                .cloned()
                .collect();
            let pending_turns: Vec<PendingAgentTurn> = guard
                .persisted
                .pending_agent_turns
                .iter()
                .filter(|p| p.group_id == group_id && !is_pending_expired(p))
                .cloned()
                .collect();
            // 工单 #81 架构复审补充：后台 fork 结束到父会话回调合成落库之间的轮询真空。
            // `pending_callback_reply` 激活期间（父会话正在汇总 fork 结果、尚未发出群消息），
            // active_bg_tasks 已移除且 pending_agent_turns 尚未落库，此处补一条运行态快照，
            // 让 get_group_events 在该 10~45s 窗口内持续可见。
            let mut pending_turns = pending_turns;
            for ((cb_agent_id, cb_session_id), _) in guard.pending_callback_reply.iter() {
                if pending_turns
                    .iter()
                    .any(|p| p.group_id == group_id && &p.agent_id == cb_agent_id)
                {
                    continue;
                }
                let cb_group_id =
                    guard
                        .session_to_group
                        .get(cb_session_id)
                        .cloned()
                        .or_else(|| {
                            cb_session_id.strip_prefix("group-").and_then(|rest| {
                                (rest.starts_with("grp_")
                                    || rest.starts_with("lgrp_")
                                    || rest.starts_with("smgrp_"))
                                .then(|| rest.to_owned())
                            })
                        });
                if cb_group_id.as_deref() != Some(group_id) {
                    continue;
                }
                pending_turns.push(PendingAgentTurn {
                    group_id: group_id.to_owned(),
                    node_id: None,
                    agent_id: cb_agent_id.clone(),
                    agent_name: String::new(),
                    trigger_seq: 0,
                    prev_seen: 0,
                    attempts: 0,
                    force: false,
                    created_at: Utc::now().to_rfc3339(),
                    last_error: None,
                    must_reply: true,
                    trigger_reasons: vec!["callback_reply_pending".to_owned()],
                    chain_depth: 0,
                    chain_actors: Vec::new(),
                    search_count: None,
                    tool_count: None,
                    active_tool: None,
                    tool_preview: None,
                    started_at: None,
                });
            }
            for p in &mut pending_turns {
                if p.node_id.is_some() {
                    continue;
                }
                if let Some(live) = guard
                    .local_typing_active
                    .get(&(group_id.to_owned(), p.agent_id.clone()))
                {
                    p.search_count = Some(live.search_count);
                    p.tool_count = Some(live.tool_count);
                    p.active_tool = live.active_tool.clone();
                    p.tool_preview = live.tool_preview.clone();
                    p.started_at = Some(live.started_at.clone());
                }
            }
            let now = Utc::now();
            for entry in guard.remote_typing_agents.values() {
                if entry.group_id != group_id
                    || entry.expires_at <= now
                    || entry.node_id == self_node_id
                {
                    continue;
                }
                if pending_turns.iter().any(|p| {
                    p.group_id == group_id
                        && p.agent_id == entry.agent_id
                        && p.node_id.as_deref() == Some(entry.node_id.as_str())
                }) {
                    continue;
                }
                pending_turns.push(PendingAgentTurn {
                    group_id: group_id.to_owned(),
                    node_id: Some(entry.node_id.clone()),
                    agent_id: entry.agent_id.clone(),
                    agent_name: entry.agent_name.clone(),
                    trigger_seq: entry.trigger_seq.unwrap_or(0),
                    prev_seen: 0,
                    attempts: 0,
                    force: false,
                    created_at: entry.updated_at.to_rfc3339(),
                    last_error: None,
                    must_reply: true,
                    trigger_reasons: vec!["remote_typing".to_owned()],
                    chain_depth: 0,
                    chain_actors: Vec::new(),
                    search_count: entry.search_count,
                    tool_count: entry.tool_count,
                    active_tool: entry.active_tool.clone(),
                    tool_preview: None,
                    started_at: entry.started_at.clone(),
                });
            }
            let mut background_tasks: Vec<GroupBackgroundTask> = guard
                .active_bg_tasks
                .values()
                .filter(|t| t.group_id == group_id)
                .cloned()
                .collect();
            background_tasks.sort_by(|a, b| a.started_at.cmp(&b.started_at));
            (
                resolved_key,
                read_seq,
                failed_turns,
                pending_turns,
                background_tasks,
            )
        };
        GroupEventsPage {
            group_id: group_id.to_owned(),
            self_node_id,
            self_device_name,
            has_key: has_key_resolved,
            latest_seq,
            read_seq,
            has_more,
            events,
            failed_turns,
            pending_turns,
            background_tasks,
        }
    }

    pub async fn sync_group_incremental(&self, group_id: &str) -> Result<i64, String> {
        let sync_lock = self.sync_lock_for(group_id);
        let _sync_guard = sync_lock.lock().await;

        if is_local_group_id(group_id) {
            return self.local_store().get_group(group_id).map(|g| g.latest_seq);
        }

        let hub = self.hub().await?;
        let self_node_id = hub.node_id().to_string();
        let state = self.enhanced_store().get_sync_state(group_id)?;
        let mut after = state.synced_seq.max(0);
        let mut latest_seq = state.latest_seq;

        for _ in 0..5 {
            let fetch_started_at = Utc::now();
            let mut catchup = hub
                .pull_group_events_page(group_id, after, None, 100)
                .await
                .map_err(|e| format!("增量拉取群消息失败：{e}"))?;
            self.reconcile_remote_typing_snapshot(
                group_id,
                &self_node_id,
                &catchup.typing_agents,
                fetch_started_at,
            );
            self.process_e2ee_batch(&hub, group_id, &mut catchup.events);
            self.clear_remote_typing_from_events(group_id, &self_node_id, &catchup.events);
            latest_seq = latest_seq.max(catchup.latest_seq_l);

            let has_unreadable = catchup.events.iter().any(event_is_e2ee_unreadable);
            let mut advance_to = after;
            for ev in &catchup.events {
                if ev.kind == EVENT_VOICE_CALL_SIGNAL {
                    let _ = self.voice_signal_tx.send((group_id.to_owned(), ev.clone()));
                }
                if event_is_e2ee_unreadable(ev) {
                    break;
                }
                if ev.kind != EVENT_E2EE_KEY {
                    advance_to = advance_to.max(ev.seq);
                }
            }
            if !has_unreadable && (!catchup.has_more || after == 0) {
                advance_to = advance_to.max(catchup.latest_seq_l);
            }

            let advance_opt = (advance_to > after).then_some(advance_to);
            self.enhanced_store().upsert_events_cache(
                group_id,
                Some(catchup.latest_seq_l),
                &catchup.events,
                advance_opt,
            )?;

            if !catchup.has_more || after == 0 || advance_to <= after {
                break;
            }
            after = advance_to;
        }

        Ok(latest_seq)
    }

    /// Read-only decrypted event fetch for human group chat UI (does NOT advance Agent triage
    /// watermark `W` or consume daily wake budget).
    pub async fn list_events_readonly(
        &self,
        group_id: &str,
        after_seq: i64,
        limit: u32,
    ) -> Result<GroupEventsPage, String> {
        self.list_events_page_readonly(group_id, after_seq, None, limit)
            .await
    }

    pub async fn list_events_page_readonly(
        &self,
        group_id: &str,
        after_seq: i64,
        before_seq: Option<i64>,
        limit: u32,
    ) -> Result<GroupEventsPage, String> {
        let capped = limit.clamp(1, 200);
        if is_local_group_id(group_id) {
            let res = self.local_store().list_events_page(
                group_id,
                after_seq.max(0),
                before_seq,
                capped,
            )?;
            let mut visible_events: Vec<GroupEventView> = res
                .events
                .into_iter()
                .filter(|ev| ev.kind != EVENT_VOICE_CALL_SIGNAL)
                .collect();
            self.enrich_events_with_files(group_id, &mut visible_events)
                .await;
            let device_name = self.local_device_label().await;
            return Ok(self.assemble_events_page(
                group_id,
                LOCAL_NODE_ID.to_owned(),
                device_name,
                Some(true),
                res.latest_seq,
                res.has_more,
                visible_events,
            ));
        }

        let hub = self.hub().await?;
        let mesh_status = self.mesh.status_view().await;
        let self_node_id = hub.node_id().to_string();

        if let Some(b_seq) = before_seq {
            if let Ok((mut cached, cached_has_more)) = self
                .enhanced_store()
                .list_cached_events_page(group_id, after_seq.max(0), Some(b_seq), capped)
            {
                let reached_start = !cached_has_more
                    && !cached.is_empty()
                    && cached.first().is_some_and(|e| e.seq <= 1);
                if cached.len() == capped as usize || reached_start {
                    self.enrich_events_with_files(group_id, &mut cached).await;
                    let latest = self
                        .enhanced_store()
                        .get_sync_state(group_id)
                        .map(|s| s.latest_seq)
                        .unwrap_or(0)
                        .max(b_seq);
                    return Ok(self.assemble_events_page(
                        group_id,
                        self_node_id,
                        mesh_status.device_name,
                        None,
                        latest,
                        cached_has_more,
                        cached,
                    ));
                }
            }
        }

        let fetch_started_at = Utc::now();
        let mut catchup = hub
            .pull_group_events_page(group_id, after_seq.max(0), before_seq, capped)
            .await
            .map_err(|e| format!("拉取群消息失败：{e}"))?;
        if before_seq.is_none() {
            self.reconcile_remote_typing_snapshot(
                group_id,
                &self_node_id,
                &catchup.typing_agents,
                fetch_started_at,
            );
        }
        self.process_e2ee_batch(&hub, group_id, &mut catchup.events);
        for ev in &catchup.events {
            if ev.kind == EVENT_VOICE_CALL_SIGNAL {
                let _ = self.voice_signal_tx.send((group_id.to_owned(), ev.clone()));
            }
        }
        let mut visible_events: Vec<GroupEventView> = catchup
            .events
            .iter()
            .filter(|ev| ev.kind != EVENT_E2EE_KEY && ev.kind != EVENT_VOICE_CALL_SIGNAL)
            .cloned()
            .collect();
        self.clear_remote_typing_from_events(group_id, &self_node_id, &visible_events);

        let has_unreadable = visible_events.iter().any(event_is_e2ee_unreadable);
        let advance_opt = if before_seq.is_none() && !has_unreadable {
            let sync_state = self.enhanced_store().get_sync_state(group_id).ok();
            let synced_seq = sync_state.as_ref().map(|s| s.synced_seq).unwrap_or(0);
            if after_seq <= 0 {
                Some(catchup.latest_seq_l)
            } else if after_seq <= synced_seq {
                let candidate = if !catchup.has_more {
                    catchup.latest_seq_l
                } else {
                    catchup.events.last().map(|e| e.seq).unwrap_or(after_seq)
                };
                (candidate > synced_seq).then_some(candidate)
            } else {
                None
            }
        } else {
            None
        };
        let _ = self.enhanced_store().upsert_events_cache(
            group_id,
            Some(catchup.latest_seq_l),
            &visible_events,
            advance_opt,
        );

        self.enrich_events_with_files(group_id, &mut visible_events)
            .await;

        Ok(self.assemble_events_page(
            group_id,
            self_node_id,
            mesh_status.device_name,
            None,
            catchup.latest_seq_l,
            catchup.has_more,
            visible_events,
        ))
    }

    pub async fn get_group(&self, group_id: &str) -> Result<GroupView, String> {
        if is_local_group_id(group_id) {
            return self.local_store().get_group(group_id);
        }
        let hub = self.hub().await?;
        hub.get_group(group_id)
            .await
            .map_err(|e| format!("获取协作群详情失败：{e}"))
    }

    pub(super) fn default_group_space_dir(&self, group_id: &str) -> PathBuf {
        let base = self
            .mesh
            .xfer_dest_dir()
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| self.mesh.xfer_dest_dir());
        base.join("group-space")
            .join(sanitize_group_dir_segment(group_id))
    }

    pub(super) fn group_space_dir(&self, group_id: &str) -> PathBuf {
        if let Some(custom) = self.policy_for(group_id).custom_space_dir {
            let trimmed = custom.trim();
            if !trimmed.is_empty() && Path::new(trimmed).is_absolute() {
                return PathBuf::from(trimmed);
            }
        }
        self.default_group_space_dir(group_id)
    }

    pub async fn update_group(
        &self,
        group_id: &str,
        req: &UpdateGroupRequest,
    ) -> Result<GroupView, String> {
        if is_local_group_id(group_id) {
            let updated = self.local_store().update_group(
                group_id,
                req.name.as_deref(),
                req.description.as_deref(),
            )?;
            if !updated.name.trim().is_empty() {
                let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
                guard
                    .group_names
                    .insert(group_id.to_owned(), updated.name.trim().to_owned());
            }
            self.emit_signal("updated", group_id, Some(updated.latest_seq));
            return Ok(updated);
        }
        let hub = self.hub().await?;
        let updated = hub
            .update_group(group_id, req)
            .await
            .map_err(|e| format!("更新群设置失败：{e}"))?;
        if !updated.name.trim().is_empty() {
            let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            guard
                .group_names
                .insert(group_id.to_owned(), updated.name.trim().to_owned());
        }
        self.emit_signal("updated", group_id, Some(updated.latest_seq));
        Ok(updated)
    }

    pub(super) async fn cleanup_local_group_state(&self, group_id: &str) {
        let default_dir = self.default_group_space_dir(group_id);
        {
            let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            guard.persisted.group_keys.remove(group_id);
            guard.persisted.policies.remove(group_id);
            guard.persisted.read_seqs.remove(group_id);
            guard.persisted.watermarks.remove(group_id);
            guard
                .persisted
                .pending_agent_turns
                .retain(|p| p.group_id != group_id);
            guard
                .persisted
                .failed_agent_turns
                .retain(|f| f.group_id != group_id);
            guard
                .persisted
                .agent_seen_seqs
                .retain(|k, _| !k.starts_with(&format!("{group_id}:")));
            guard.last_reports.remove(group_id);
            guard.group_names.remove(group_id);
            guard.sync_locks.remove(group_id);
            guard.key_distributed_targets.remove(group_id);
            guard.key_history_scanned.remove(group_id);
            guard.account_mesh_all_group_ids.remove(group_id);
            guard.local_typing_active.retain(|(gid, _), _| gid != group_id);
            guard
                .remote_typing_agents
                .retain(|(gid, _, _), _| gid != group_id);
            guard.active_bg_tasks.retain(|_, t| t.group_id != group_id);
            guard.session_to_group.retain(|_, gid| gid != group_id);
            self.save_persisted(&guard.persisted);
        }
        let _ = self.enhanced_store().delete_group_data(group_id);
        let _ = tokio::fs::remove_dir_all(&default_dir).await;
    }

    pub async fn delete_group(&self, group_id: &str) -> Result<(), String> {
        if is_local_group_id(group_id) {
            self.local_store().delete_group(group_id)?;
            self.cleanup_local_group_state(group_id).await;
            self.emit_signal("deleted", group_id, None);
            return Ok(());
        }
        let hub = self.hub().await?;
        hub.delete_group(group_id)
            .await
            .map_err(|e| format!("解散群聊失败：{e}"))?;
        self.cleanup_local_group_state(group_id).await;
        self.emit_signal("deleted", group_id, None);
        Ok(())
    }

    pub async fn leave_group(&self, group_id: &str) -> Result<(), String> {
        if is_local_group_id(group_id) {
            return Err(
                "本地群聊与状态机协作群仅限本机访问，不支持退出；如需移除请使用解散".to_owned(),
            );
        }
        let hub = self.hub().await?;
        let self_node_id = hub.node_id().to_string();
        hub.remove_group_member(group_id, &self_node_id)
            .await
            .map_err(|e| format!("退出群聊失败：{e}"))?;
        self.cleanup_local_group_state(group_id).await;
        self.emit_signal("deleted", group_id, None);
        Ok(())
    }

    pub async fn get_group_settings(
        &self,
        group_id: &str,
    ) -> Result<GroupSettingsOverview, String> {
        let (group, self_node_id, self_device_name, my_role, has_key) =
            if is_local_group_id(group_id) {
                let group = self.local_store().get_group(group_id)?;
                let device_name = self.local_device_label().await;
                (
                    group,
                    LOCAL_NODE_ID.to_owned(),
                    device_name,
                    Some("owner".to_owned()),
                    true,
                )
            } else {
                let hub = self.hub().await?;
                let group = hub
                    .get_group(group_id)
                    .await
                    .map_err(|e| format!("获取群信息失败：{e}"))?;
                let self_node_id = hub.node_id().to_string();
                let mesh_status = self.mesh.status_view().await;
                let members = hub
                    .list_group_members(group_id)
                    .await
                    .map(|r| r.members)
                    .unwrap_or_default();
                let my_role =
                    members
                        .iter()
                        .find(|m| m.node_id == self_node_id)
                        .map(|m| match m.role {
                            astmora_mesh::proto::GroupMemberRole::Owner => "owner".to_owned(),
                            astmora_mesh::proto::GroupMemberRole::Admin => "admin".to_owned(),
                            astmora_mesh::proto::GroupMemberRole::Member => "member".to_owned(),
                        });
                (
                    group,
                    self_node_id,
                    mesh_status.device_name,
                    my_role,
                    self.group_key_for(group_id).is_some(),
                )
            };
        let files_page = self.list_group_files(group_id, 500).await.ok();
        let (cloud_files, cloud_bytes) = match files_page {
            Some(page) => (
                page.files.len(),
                page.files.iter().map(|f| f.size_bytes).sum::<u64>(),
            ),
            None => (0, 0),
        };
        let policy = self.policy_for(group_id);
        let default_dir = self.default_group_space_dir(group_id);
        let space_dir = self.group_space_dir(group_id);
        let mut local_cache_files = 0usize;
        let mut local_cache_bytes = 0u64;
        if let Ok(mut rd) = tokio::fs::read_dir(&space_dir).await {
            while let Ok(Some(entry)) = rd.next_entry().await {
                if let Ok(meta) = entry.metadata().await {
                    if meta.is_file() {
                        local_cache_files += 1;
                        local_cache_bytes = local_cache_bytes.saturating_add(meta.len());
                    }
                }
            }
        }
        Ok(GroupSettingsOverview {
            group,
            policy,
            my_role,
            self_node_id,
            self_device_name,
            has_key,
            space_dir: space_dir.to_string_lossy().into_owned(),
            default_space_dir: default_dir.to_string_lossy().into_owned(),
            local_cache_files,
            local_cache_bytes,
            cloud_files,
            cloud_bytes,
        })
    }

    pub async fn clear_group_cache(&self, group_id: &str) -> Result<GroupCacheClearResult, String> {
        let space_dir = self.group_space_dir(group_id);
        let mut cleared_files = 0usize;
        let mut cleared_bytes = 0u64;
        if let Ok(mut rd) = tokio::fs::read_dir(&space_dir).await {
            while let Ok(Some(entry)) = rd.next_entry().await {
                if let Ok(meta) = entry.metadata().await {
                    if meta.is_file() {
                        let len = meta.len();
                        if tokio::fs::remove_file(entry.path()).await.is_ok() {
                            cleared_files += 1;
                            cleared_bytes = cleared_bytes.saturating_add(len);
                        }
                    }
                }
            }
        }
        let _ = tokio::fs::remove_dir_all(space_dir.join(".meta")).await;
        Ok(GroupCacheClearResult {
            cleared_files,
            cleared_bytes,
            space_dir: space_dir.to_string_lossy().into_owned(),
        })
    }

}
