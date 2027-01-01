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
    pub(super) fn spawn_runtime_event_bridge(&self, runtime: Runtime) {
        let mgr = self.clone();
        let mut rx = runtime.subscribe_events();
        tokio::spawn(async move {
            loop {
                match rx.recv().await {
                    Ok(envelope) => {
                        let agent_id = envelope.agent_id;
                        match envelope.event {
                            RuntimeEvent::TurnStart {
                                agent_id: turn_agent_id,
                                session_id,
                                ..
                            } => {
                                let Some(group_id) = mgr.resolve_group_id_for_session(&session_id)
                                else {
                                    continue;
                                };
                                if session_id != group_window_session_id(&group_id) {
                                    continue;
                                }
                                let aid = if turn_agent_id.trim().is_empty() {
                                    agent_id.clone()
                                } else {
                                    turn_agent_id
                                };
                                let mut guard =
                                    mgr.inner.lock().unwrap_or_else(|e| e.into_inner());
                                if let Some(entry) =
                                    guard.local_typing_active.get_mut(&(group_id, aid))
                                {
                                    entry.search_count = 0;
                                    entry.tool_count = 0;
                                    entry.active_tool = None;
                                    entry.tool_preview = None;
                                    entry.started_at = Utc::now().to_rfc3339();
                                }
                            }
                            RuntimeEvent::ToolStart {
                                session_id,
                                name,
                                arguments,
                                ..
                            } => {
                                let Some(group_id) = mgr.resolve_group_id_for_session(&session_id)
                                else {
                                    continue;
                                };
                                let clean_name = crate::live_activity::clean_tool_name(&name);
                                if clean_name.is_empty() {
                                    continue;
                                }
                                let base_name = mgr.resolve_agent_display_name(&runtime, &agent_id);
                                let fallback_name = mgr.resolve_agent_group_display_name(
                                    &group_id, &agent_id, &base_name,
                                );
                                mgr.record_local_tool_start(
                                    &group_id,
                                    &session_id,
                                    &agent_id,
                                    &fallback_name,
                                    &clean_name,
                                    &arguments,
                                );
                            }
                            RuntimeEvent::SessionForked {
                                parent_session_id,
                                session_id,
                                goal,
                                background,
                                ..
                            } => {
                                let Some(group_id) =
                                    mgr.resolve_group_id_for_session(&parent_session_id)
                                else {
                                    continue;
                                };
                                {
                                    let mut guard =
                                        mgr.inner.lock().unwrap_or_else(|e| e.into_inner());
                                    guard
                                        .session_to_group
                                        .insert(session_id.clone(), group_id.clone());
                                }
                                if !background {
                                    continue;
                                }
                                let base_name = mgr.resolve_agent_display_name(&runtime, &agent_id);
                                let agent_name = mgr.resolve_agent_group_display_name(
                                    &group_id, &agent_id, &base_name,
                                );
                                let trigger_seq = {
                                    let mut guard =
                                        mgr.inner.lock().unwrap_or_else(|e| e.into_inner());
                                    let seen_key = format!("{group_id}:{agent_id}");
                                    let seq = guard.in_flight_agent_turns.get(&seen_key).copied();
                                    if let Some(s) = seq {
                                        guard.fork_origin_seq.insert(session_id.clone(), s);
                                    }
                                    if let Some(chain) =
                                        guard.in_flight_turn_chains.get(&seen_key).cloned()
                                    {
                                        guard.fork_origin_chain.insert(session_id.clone(), chain);
                                    }
                                    guard.active_bg_tasks.insert(
                                        session_id.clone(),
                                        GroupBackgroundTask {
                                            group_id: group_id.clone(),
                                            agent_id: agent_id.clone(),
                                            agent_name: agent_name.clone(),
                                            session_id: session_id.clone(),
                                            goal: goal.clone(),
                                            trigger_seq: seq,
                                            started_at: Utc::now().to_rfc3339(),
                                        },
                                    );
                                    seq
                                };
                                mgr.emit_signal("updated", &group_id, trigger_seq);
                            }
                            RuntimeEvent::SessionFinished {
                                parent_session_id,
                                session_id,
                                background,
                                ..
                            } => {
                                if !background {
                                    continue;
                                }
                                let group_opt = {
                                    let mut guard =
                                        mgr.inner.lock().unwrap_or_else(|e| e.into_inner());
                                    guard
                                        .active_bg_tasks
                                        .remove(&session_id)
                                        .map(|t| t.group_id)
                                };
                                let group_id_opt = group_opt.or_else(|| {
                                    mgr.resolve_group_id_for_session(&parent_session_id)
                                });
                                if let Some(group_id) = group_id_opt {
                                    mgr.emit_signal("updated", &group_id, None);
                                }
                            }
                            RuntimeEvent::ForkCallbackDelivered {
                                parent_session_id,
                                fork_session_ids,
                                triggered_turn,
                            } => {
                                if !triggered_turn {
                                    continue;
                                }
                                let Some(group_id) =
                                    mgr.resolve_group_id_for_session(&parent_session_id)
                                else {
                                    continue;
                                };
                                let reply_to_seq = {
                                    let mut guard =
                                        mgr.inner.lock().unwrap_or_else(|e| e.into_inner());
                                    let mut found = None;
                                    let mut found_chain: Option<(u32, Vec<String>)> = None;
                                    for fid in &fork_session_ids {
                                        guard.active_bg_tasks.remove(fid);
                                        if let Some(s) = guard.fork_origin_seq.remove(fid) {
                                            if found.is_none() {
                                                found = Some(s);
                                            }
                                        }
                                        if let Some(chain) = guard.fork_origin_chain.remove(fid) {
                                            if found_chain.is_none() {
                                                found_chain = Some(chain);
                                            }
                                        }
                                    }
                                    guard.pending_callback_reply.insert(
                                        (agent_id.clone(), parent_session_id.clone()),
                                        found,
                                    );
                                    if let Some(chain) = found_chain {
                                        guard.pending_callback_chain.insert(
                                            (agent_id.clone(), parent_session_id.clone()),
                                            chain,
                                        );
                                    }
                                    found
                                };
                                let base_name = mgr.resolve_agent_display_name(&runtime, &agent_id);
                                let agent_name = mgr.resolve_agent_group_display_name(
                                    &group_id, &agent_id, &base_name,
                                );
                                mgr.emit_agent_typing_for_seq(
                                    &group_id,
                                    &agent_id,
                                    &agent_name,
                                    reply_to_seq,
                                    true,
                                );
                            }
                            RuntimeEvent::Done {
                                agent_id: done_agent_id,
                                session_id,
                                assistant_seq,
                                content,
                            } => {
                                let Some(group_id) = mgr.resolve_group_id_for_session(&session_id)
                                else {
                                    continue;
                                };
                                let key = (done_agent_id.clone(), session_id.clone());
                                let should_deliver = {
                                    let mut guard =
                                        mgr.inner.lock().unwrap_or_else(|e| e.into_inner());
                                    if guard.direct_turn_active.contains(&key) {
                                        None
                                    } else if let Some(reply_to_seq) =
                                        guard.pending_callback_reply.remove(&key)
                                    {
                                        let inherited_chain =
                                            guard.pending_callback_chain.remove(&key);
                                        let already_posted = assistant_seq.is_some_and(|s| {
                                            guard.posted_assistant_seqs.contains(&(
                                                done_agent_id.clone(),
                                                session_id.clone(),
                                                s,
                                            ))
                                        });
                                        if already_posted {
                                            None
                                        } else {
                                            if let Some(s) = assistant_seq {
                                                if guard.posted_assistant_seqs.len() > 256 {
                                                    guard.posted_assistant_seqs.clear();
                                                }
                                                guard.posted_assistant_seqs.insert((
                                                    done_agent_id.clone(),
                                                    session_id.clone(),
                                                    s,
                                                ));
                                            }
                                            Some((reply_to_seq, inherited_chain))
                                        }
                                    } else {
                                        None
                                    }
                                };
                                let Some((reply_to_seq, inherited_chain)) = should_deliver else {
                                    continue;
                                };
                                let base_name =
                                    mgr.resolve_agent_display_name(&runtime, &done_agent_id);
                                let agent_name = mgr.resolve_agent_group_display_name(
                                    &group_id,
                                    &done_agent_id,
                                    &base_name,
                                );
                                let reply = content.trim().to_owned();
                                if reply.is_empty() || is_silent_skip_reply(&reply) {
                                    mgr.emit_agent_typing_for_seq(
                                        &group_id,
                                        &done_agent_id,
                                        &agent_name,
                                        reply_to_seq,
                                        false,
                                    );
                                    continue;
                                }
                                let mgr_post = mgr.clone();
                                tokio::spawn(async move {
                                    let self_node_id = mgr_post
                                        .effective_self_node_id_for_group(&group_id)
                                        .await
                                        .unwrap_or_else(|_| LOCAL_NODE_ID.to_owned());
                                    let attached_ids = mgr_post
                                        .collect_and_upload_reply_exports(
                                            &group_id,
                                            &done_agent_id,
                                            &reply,
                                        )
                                        .await;
                                    // 受控一跳 @ 接力（工单 #81）：从回复正文解析显式 @<群内其他智能体>，
                                    // 沿用发起回合的 chain_depth / chain_actors 防环状态机与智能体配置深度，代码块内文本不触发。
                                    let actor = crate::group_logic::actor_key(
                                        &self_node_id,
                                        &done_agent_id,
                                    );
                                    let (cb_chain_depth, mut cb_chain_actors) = inherited_chain
                                        .unwrap_or_else(|| (1, vec![actor.clone()]));
                                    if !cb_chain_actors.iter().any(|a| a == &actor) {
                                        cb_chain_actors.push(actor.clone());
                                    }
                                    let max_relay_depth = mgr_post
                                        .enhanced_store()
                                        .get_agent_settings(&group_id, &done_agent_id)
                                        .map(|s| s.max_chain_depth.clamp(1, 10))
                                        .unwrap_or(DEFAULT_MAX_AGENT_CHAIN_DEPTH);
                                    let group_agents =
                                        mgr_post.list_agents(&group_id).await.unwrap_or_default();
                                    let relay_mentions = build_relay_mentions(
                                        &reply,
                                        &self_node_id,
                                        &done_agent_id,
                                        cb_chain_depth,
                                        &cb_chain_actors,
                                        &group_agents,
                                        max_relay_depth,
                                    );
                                    let mut payload = json!({
                                        "sender_type": "agent",
                                        "sender_agent_id": done_agent_id,
                                        "sender_agent_name": agent_name,
                                        "sender_agent_nickname": agent_name,
                                        "from_background_fork": true,
                                        "trigger_chain_depth": cb_chain_depth,
                                        "trigger_chain_actors": cb_chain_actors,
                                    });
                                    if let Value::Object(ref mut m) = payload {
                                        if let Some(rseq) = reply_to_seq {
                                            m.insert("reply_to_seq".to_owned(), json!(rseq));
                                        }
                                        if !attached_ids.is_empty() {
                                            m.insert("file_ids".to_owned(), json!(attached_ids));
                                        }
                                    }
                                    let res = mgr_post
                                        .post_event_with_retry(
                                            &group_id,
                                            &PostGroupEventRequest {
                                                kind: EVENT_MESSAGE.to_owned(),
                                                task_id: None,
                                                body: reply,
                                                payload,
                                                mentions: relay_mentions,
                                                artifact: None,
                                            },
                                        )
                                        .await;
                                    mgr_post.emit_agent_typing_for_seq(
                                        &group_id,
                                        &done_agent_id,
                                        &agent_name,
                                        reply_to_seq,
                                        false,
                                    );
                                    if let Err(err) = res {
                                        tracing::warn!(
                                            group_id = %group_id,
                                            agent_id = %done_agent_id,
                                            error = %err,
                                            "failed to post background fork callback reply to group"
                                        );
                                    }
                                });
                            }
                            RuntimeEvent::Error { session_id, .. } => {
                                let Some(group_id) = mgr.resolve_group_id_for_session(&session_id)
                                else {
                                    continue;
                                };
                                let key = (agent_id.clone(), session_id.clone());
                                let cleared = {
                                    let mut guard =
                                        mgr.inner.lock().unwrap_or_else(|e| e.into_inner());
                                    guard.pending_callback_chain.remove(&key);
                                    guard.pending_callback_reply.remove(&key)
                                };
                                if let Some(reply_to_seq) = cleared {
                                    let agent_name =
                                        mgr.resolve_agent_display_name(&runtime, &agent_id);
                                    mgr.emit_agent_typing_for_seq(
                                        &group_id,
                                        &agent_id,
                                        &agent_name,
                                        reply_to_seq,
                                        false,
                                    );
                                }
                            }
                            _ => {}
                        }
                    }
                    Err(broadcast::error::RecvError::Lagged(skipped)) => {
                        tracing::warn!(skipped, "group runtime event bridge lagged");
                    }
                    Err(broadcast::error::RecvError::Closed) => break,
                }
            }
        });
    }

    pub async fn stop_group_agent(
        &self,
        group_id: &str,
        agent_id: &str,
        session_id: Option<&str>,
    ) -> Result<Value, String> {
        let clean_agent = agent_id.trim();
        if clean_agent.is_empty() {
            return Err("agent_id 不能为空".to_owned());
        }
        let runtime = self
            .attached_runtime()
            .ok_or_else(|| "本地运行时未就绪".to_owned())?;
        let agent_name = self.resolve_agent_display_name(&runtime, clean_agent);

        if let Some(target_sid) = session_id.map(str::trim).filter(|s| !s.is_empty()) {
            let stopped = runtime.stop(clean_agent, target_sid);
            {
                let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
                guard.active_bg_tasks.remove(target_sid);
                guard.fork_origin_seq.remove(target_sid);
                guard.fork_origin_chain.remove(target_sid);
            }
            self.emit_signal("updated", group_id, None);
            return Ok(json!({
                "ok": true,
                "group_id": group_id,
                "agent_id": clean_agent,
                "session_id": target_sid,
                "stopped": stopped,
                "scope": "background_fork",
            }));
        }

        let main_sid = group_window_session_id(group_id);
        let cleared_seqs: Vec<i64> = {
            let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            let mut seqs = Vec::new();
            let seen_key = format!("{group_id}:{clean_agent}");
            if let Some(seq) = guard.in_flight_agent_turns.get(&seen_key).copied() {
                seqs.push(seq);
            }
            for p in &guard.persisted.pending_agent_turns {
                if p.group_id == group_id && p.agent_id == clean_agent {
                    if !seqs.contains(&p.trigger_seq) {
                        seqs.push(p.trigger_seq);
                    }
                }
            }
            for seq in &seqs {
                guard.manually_stopped_turns.insert((
                    group_id.to_owned(),
                    clean_agent.to_owned(),
                    *seq,
                ));
            }
            guard
                .persisted
                .pending_agent_turns
                .retain(|p| !(p.group_id == group_id && p.agent_id == clean_agent));
            guard
                .pending_callback_reply
                .remove(&(clean_agent.to_owned(), main_sid.clone()));
            guard
                .pending_callback_chain
                .remove(&(clean_agent.to_owned(), main_sid.clone()));
            let _ = self.config.save_internal_json(
                INTERNAL_GROUP_STATE_KEY,
                "Astmora collaboration group local state",
                &guard.persisted,
            );
            seqs
        };
        let stopped = runtime.stop(clean_agent, &main_sid);
        self.emit_agent_typing_for_seq(group_id, clean_agent, &agent_name, None, false);
        self.emit_signal("updated", group_id, None);
        Ok(json!({
            "ok": true,
            "group_id": group_id,
            "agent_id": clean_agent,
            "session_id": main_sid,
            "stopped": stopped,
            "cleared_seqs": cleared_seqs,
            "scope": "main_window",
        }))
    }


    pub fn emit_voice_room_signal(
        &self,
        group_id: &str,
        group_name: Option<String>,
        preview: Option<String>,
    ) {
        let _ = self.signal_tx.send(GroupWsSignal {
            event: "voice_room".to_owned(),
            group_id: group_id.to_owned(),
            group_name,
            preview,
            ..Default::default()
        });
    }

    pub async fn post_voice_event(
        &self,
        group_id: &str,
        kind: &str,
        body: &str,
        payload: Value,
        mentions: Vec<GroupMention>,
    ) -> Result<GroupEventView, String> {
        let req = PostGroupEventRequest {
            kind: kind.to_owned(),
            task_id: None,
            body: body.to_owned(),
            payload,
            mentions,
            artifact: None,
        };
        let suppress_toast = kind == EVENT_VOICE_CALL_SIGNAL;
        self.post_event_internal(group_id, &req, suppress_toast, false)
            .await
    }

    pub(super) fn emit_signal(&self, event: &str, group_id: &str, seq: Option<i64>) {
        let _ = self.signal_tx.send(GroupWsSignal {
            event: event.to_owned(),
            group_id: group_id.to_owned(),
            seq,
            ..Default::default()
        });
    }

    pub(super) async fn resolve_group_name(&self, group_id: &str) -> Option<String> {
        if let Some(cached) = self
            .inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .group_names
            .get(group_id)
            .cloned()
        {
            return Some(cached);
        }
        if is_local_group_id(group_id) {
            let grp = self.local_store().get_group(group_id).ok()?;
            let name = grp.name.trim().to_owned();
            if !name.is_empty() {
                self.inner
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .group_names
                    .insert(group_id.to_owned(), name.clone());
                return Some(name);
            }
            return None;
        }
        let hub = self.hub().await.ok()?;
        let grp = hub.get_group(group_id).await.ok()?;
        let name = grp.name.trim().to_owned();
        if !name.is_empty() {
            self.inner
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .group_names
                .insert(group_id.to_owned(), name.clone());
            Some(name)
        } else {
            None
        }
    }

    pub(super) fn format_signal_preview(ev: &GroupEventView) -> String {
        let trimmed = ev.body.trim();
        if !trimmed.is_empty() {
            let single_line: String = trimmed.split_whitespace().collect::<Vec<_>>().join(" ");
            let mut out = String::new();
            for (idx, ch) in single_line.chars().enumerate() {
                if idx >= 96 {
                    out.push('…');
                    break;
                }
                out.push(ch);
            }
            return out;
        }
        let fids = extract_event_file_ids(ev);
        if !fids.is_empty() {
            return format!("[发送了 {} 个文件]", fids.len());
        }
        String::new()
    }

    pub(super) fn signal_sender_label(ev: &GroupEventView) -> String {
        if ev.payload.get("sender_type").and_then(Value::as_str) == Some("agent") {
            if let Some(name) = ev
                .payload
                .get("sender_agent_name")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                return name.to_owned();
            }
        }
        if !ev.sender_name.trim().is_empty() {
            return ev.sender_name.trim().to_owned();
        }
        ev.sender_node_id.chars().take(10).collect()
    }

    pub(super) async fn emit_message_signal_from_event(
        &self,
        group_id: &str,
        ev: &GroupEventView,
        self_node_id: &str,
        mentioned_me_hint: bool,
    ) {
        if ev.kind == EVENT_E2EE_KEY {
            self.emit_signal("updated", group_id, Some(ev.seq));
            return;
        }
        if ev.kind == EVENT_VOICE_CALL_SIGNAL {
            let _ = self.voice_signal_tx.send((group_id.to_owned(), ev.clone()));
            return;
        }
        let is_agent_msg = ev.payload.get("sender_type").and_then(Value::as_str) == Some("agent");
        let self_sent = ev.sender_node_id == self_node_id && !is_agent_msg;
        let mentioned_me = mentioned_me_hint
            || (!self_sent && ev.mentions.iter().any(|m| m.node_id == self_node_id));
        let muted = self.policy_for(group_id).muted;
        let group_name = self.resolve_group_name(group_id).await;
        let sender_name = Self::signal_sender_label(ev);
        let preview = Self::format_signal_preview(ev);
        let _ = self.signal_tx.send(GroupWsSignal {
            event: "message".to_owned(),
            group_id: group_id.to_owned(),
            seq: Some(ev.seq),
            node_id: None,
            agent_id: ev
                .payload
                .get("sender_agent_id")
                .and_then(Value::as_str)
                .map(str::to_owned),
            agent_name: if is_agent_msg {
                Some(sender_name.clone())
            } else {
                None
            },
            typing: None,
            expires_at: None,
            error: None,
            group_name,
            sender_name: Some(sender_name),
            preview: if preview.is_empty() {
                None
            } else {
                Some(preview)
            },
            mentioned_me: Some(mentioned_me),
            muted: Some(muted),
            self_sent: Some(self_sent),
            ..Default::default()
        });
    }

    pub(super) async fn emit_incoming_message_signal(
        &self,
        group_id: &str,
        seq: i64,
        mentioned_me_hint: bool,
    ) {
        let Ok(hub) = self.hub().await else {
            self.emit_signal("message", group_id, Some(seq));
            return;
        };
        let self_node_id = hub.node_id().to_string();
        let after = seq.saturating_sub(1);
        if let Ok(page) = self.list_events_readonly(group_id, after, 10).await {
            if let Some(ev) = page.events.iter().find(|e| e.seq == seq) {
                self.emit_message_signal_from_event(group_id, ev, &self_node_id, mentioned_me_hint)
                    .await;
                return;
            }
            if page.latest_seq >= seq {
                // Hidden control event (e.g. e2ee.key or voice.call.signal) already processed.
                return;
            }
        }
        let muted = self.policy_for(group_id).muted;
        let group_name = self.resolve_group_name(group_id).await;
        let _ = self.signal_tx.send(GroupWsSignal {
            event: "message".to_owned(),
            group_id: group_id.to_owned(),
            seq: Some(seq),
            node_id: None,
            agent_id: None,
            agent_name: None,
            typing: None,
            expires_at: None,
            error: None,
            group_name,
            sender_name: None,
            preview: None,
            mentioned_me: Some(mentioned_me_hint),
            muted: Some(muted),
            self_sent: Some(false),
            ..Default::default()
        });
    }

    pub(super) async fn emit_join_request_signal(&self, group_id: &str, seq: i64) {
        let muted = self.policy_for(group_id).muted;
        let group_name = self.resolve_group_name(group_id).await;
        let _ = self.signal_tx.send(GroupWsSignal {
            event: "join_request".to_owned(),
            group_id: group_id.to_owned(),
            seq: Some(seq),
            group_name,
            preview: Some("有新成员申请加入群聊".to_owned()),
            mentioned_me: Some(true),
            muted: Some(muted),
            self_sent: Some(false),
            ..Default::default()
        });
    }

}
