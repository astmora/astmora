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
    pub(super) fn record_local_tool_start(
        &self,
        group_id: &str,
        session_id: &str,
        agent_id: &str,
        fallback_agent_name: &str,
        tool_name: &str,
        arguments: &Value,
    ) {
        if group_id.trim().is_empty() || agent_id.trim().is_empty() || tool_name.trim().is_empty() {
            return;
        }
        let is_search = crate::live_activity::is_search_tool(tool_name);
        let preview = crate::live_activity::format_live_tool_preview(tool_name, arguments, 180);
        let preview_opt = (!preview.is_empty()).then_some(preview);
        let now_iso = Utc::now().to_rfc3339();
        let now_inst = std::time::Instant::now();
        let key = (group_id.to_owned(), agent_id.to_owned());

        let (snapshot, hub_job) = {
            let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            if guard.active_bg_tasks.contains_key(session_id) {
                return;
            }
            let entry = guard
                .local_typing_active
                .entry(key)
                .or_insert_with(|| LocalTypingEntry {
                    agent_name: fallback_agent_name.to_owned(),
                    seq: None,
                    search_count: 0,
                    tool_count: 0,
                    active_tool: None,
                    tool_preview: None,
                    started_at: now_iso.clone(),
                    last_hub_push: None,
                });
            if entry.agent_name.trim().is_empty() && !fallback_agent_name.trim().is_empty() {
                entry.agent_name = fallback_agent_name.to_owned();
            }
            if is_search {
                entry.search_count = entry.search_count.saturating_add(1);
            } else {
                entry.tool_count = entry.tool_count.saturating_add(1);
            }
            entry.active_tool = Some(tool_name.to_owned());
            entry.tool_preview = preview_opt;

            let hub_job = if !is_local_group_id(group_id)
                && entry
                    .last_hub_push
                    .is_none_or(|ts| ts.elapsed() >= Duration::from_millis(1500))
            {
                entry.last_hub_push = Some(now_inst);
                Some(HubTypingJob {
                    group_id: group_id.to_owned(),
                    agent_id: agent_id.to_owned(),
                    agent_name: entry.agent_name.clone(),
                    seq: entry.seq,
                    typing: true,
                    search_count: Some(entry.search_count),
                    tool_count: Some(entry.tool_count),
                    active_tool: entry.active_tool.clone(),
                    started_at: Some(entry.started_at.clone()),
                })
            } else {
                None
            };
            (entry.clone(), hub_job)
        };

        let _ = self.signal_tx.send(GroupWsSignal {
            event: "agent_typing".to_owned(),
            group_id: group_id.to_owned(),
            seq: snapshot.seq,
            agent_id: Some(agent_id.to_owned()),
            agent_name: Some(snapshot.agent_name),
            typing: Some(true),
            search_count: Some(snapshot.search_count),
            tool_count: Some(snapshot.tool_count),
            active_tool: snapshot.active_tool,
            tool_preview: snapshot.tool_preview,
            started_at: Some(snapshot.started_at),
            ..Default::default()
        });

        if let Some(job) = hub_job {
            let _ = self.typing_tx.send(job);
            self.ensure_typing_relay_started(None);
        }
    }

    pub(super) fn emit_agent_typing_for_seq(
        &self,
        group_id: &str,
        agent_id: &str,
        agent_name: &str,
        seq: Option<i64>,
        typing: bool,
    ) {
        let now_iso = Utc::now().to_rfc3339();
        let (signal_activity, hub_job) = if !group_id.trim().is_empty() && !agent_id.trim().is_empty()
        {
            let key = (group_id.to_owned(), agent_id.to_owned());
            let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            if typing {
                let entry = guard.local_typing_active.entry(key).or_insert_with(|| {
                    LocalTypingEntry {
                        agent_name: agent_name.to_owned(),
                        seq,
                        search_count: 0,
                        tool_count: 0,
                        active_tool: None,
                        tool_preview: None,
                        started_at: now_iso.clone(),
                        last_hub_push: None,
                    }
                });
                entry.agent_name = agent_name.to_owned();
                if seq.is_some() {
                    entry.seq = seq;
                }
                let job = if !is_local_group_id(group_id) {
                    entry.last_hub_push = Some(std::time::Instant::now());
                    Some(HubTypingJob {
                        group_id: group_id.to_owned(),
                        agent_id: agent_id.to_owned(),
                        agent_name: entry.agent_name.clone(),
                        seq: entry.seq,
                        typing: true,
                        search_count: Some(entry.search_count),
                        tool_count: Some(entry.tool_count),
                        active_tool: entry.active_tool.clone(),
                        started_at: Some(entry.started_at.clone()),
                    })
                } else {
                    None
                };
                (Some(entry.clone()), job)
            } else {
                let removed = guard.local_typing_active.remove(&key).is_some();
                let job = if removed && !is_local_group_id(group_id) {
                    Some(HubTypingJob {
                        group_id: group_id.to_owned(),
                        agent_id: agent_id.to_owned(),
                        agent_name: agent_name.to_owned(),
                        seq,
                        typing: false,
                        search_count: None,
                        tool_count: None,
                        active_tool: None,
                        started_at: None,
                    })
                } else {
                    None
                };
                (None, job)
            }
        } else {
            (None, None)
        };

        let _ = self.signal_tx.send(GroupWsSignal {
            event: "agent_typing".to_owned(),
            group_id: group_id.to_owned(),
            seq,
            agent_id: Some(agent_id.to_owned()),
            agent_name: Some(agent_name.to_owned()),
            typing: Some(typing),
            search_count: signal_activity.as_ref().map(|a| a.search_count),
            tool_count: signal_activity.as_ref().map(|a| a.tool_count),
            active_tool: signal_activity.as_ref().and_then(|a| a.active_tool.clone()),
            tool_preview: signal_activity
                .as_ref()
                .and_then(|a| a.tool_preview.clone()),
            started_at: signal_activity.as_ref().map(|a| a.started_at.clone()),
            ..Default::default()
        });

        if let Some(job) = hub_job {
            let _ = self.typing_tx.send(job);
            self.ensure_typing_relay_started(None);
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn emit_remote_typing_signal(
        &self,
        group_id: &str,
        node_id: &str,
        agent_id: &str,
        agent_name: &str,
        seq: Option<i64>,
        typing: bool,
        expires_at: Option<String>,
        activity: Option<RemoteTypingActivity>,
    ) {
        let _ = self.signal_tx.send(GroupWsSignal {
            event: "agent_typing".to_owned(),
            group_id: group_id.to_owned(),
            seq,
            node_id: Some(node_id.to_owned()),
            agent_id: Some(agent_id.to_owned()),
            agent_name: Some(agent_name.to_owned()),
            typing: Some(typing),
            expires_at,
            search_count: activity.as_ref().and_then(|a| a.search_count),
            tool_count: activity.as_ref().and_then(|a| a.tool_count),
            active_tool: activity.as_ref().and_then(|a| a.active_tool.clone()),
            started_at: activity.as_ref().and_then(|a| a.started_at.clone()),
            ..Default::default()
        });
    }

    pub(super) fn ensure_typing_relay_started(&self, stop_rx_opt: Option<watch::Receiver<bool>>) {
        if tokio::runtime::Handle::try_current().is_err() {
            return;
        }
        let rx_opt = {
            let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            guard.typing_rx.take()
        };
        let Some(mut rx) = rx_opt else {
            return;
        };
        let mut stop_rx = stop_rx_opt.unwrap_or_else(|| self.turn_stop_tx.subscribe());
        let mut turn_stop_rx = self.turn_stop_tx.subscribe();
        let mgr = self.clone();
        tokio::spawn(async move {
            let mut heartbeat = tokio::time::interval(Duration::from_secs(25));
            heartbeat.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            heartbeat.tick().await;

            let mut sweep = tokio::time::interval(Duration::from_secs(10));
            sweep.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            sweep.tick().await;

            loop {
                tokio::select! {
                    changed = stop_rx.changed() => {
                        if changed.is_err() || *stop_rx.borrow() {
                            break;
                        }
                    }
                    changed = turn_stop_rx.changed() => {
                        if changed.is_err() || *turn_stop_rx.borrow() {
                            break;
                        }
                    }
                    maybe_job = rx.recv() => {
                        let Some(job) = maybe_job else {
                            break;
                        };
                        if job.typing {
                            let still_active = {
                                let guard = mgr.inner.lock().unwrap_or_else(|e| e.into_inner());
                                guard.local_typing_active.contains_key(&(
                                    job.group_id.clone(),
                                    job.agent_id.clone(),
                                ))
                            };
                            if !still_active {
                                continue;
                            }
                        }
                        if let Ok(hub) = mgr.hub().await {
                            if let Err(err) = hub
                                .post_group_typing(
                                    &job.group_id,
                                    &PostGroupTypingRequest {
                                        agent_id: job.agent_id,
                                        agent_name: job.agent_name,
                                        seq: job.seq,
                                        typing: job.typing,
                                        ttl_secs: job.typing.then_some(60),
                                        search_count: job.search_count,
                                        tool_count: job.tool_count,
                                        active_tool: job.active_tool,
                                        started_at: job.started_at,
                                    },
                                )
                                .await
                            {
                                tracing::debug!(
                                    group_id = %job.group_id,
                                    error = %err,
                                    "failed to publish group typing state to hub"
                                );
                            }
                        }
                    }
                    _ = heartbeat.tick() => {
                        let snapshot: Vec<(String, String, LocalTypingEntry)> = {
                            let guard = mgr.inner.lock().unwrap_or_else(|e| e.into_inner());
                            guard
                                .local_typing_active
                                .iter()
                                .filter(|((gid, _), _)| !is_local_group_id(gid))
                                .map(|((gid, aid), entry)| (gid.clone(), aid.clone(), entry.clone()))
                                .collect()
                        };
                        if !snapshot.is_empty() {
                            if let Ok(hub) = mgr.hub().await {
                                for (gid, aid, entry) in snapshot {
                                    let _ = hub
                                        .post_group_typing(
                                            &gid,
                                            &PostGroupTypingRequest {
                                                agent_id: aid,
                                                agent_name: entry.agent_name,
                                                seq: entry.seq,
                                                typing: true,
                                                ttl_secs: Some(60),
                                                search_count: Some(entry.search_count),
                                                tool_count: Some(entry.tool_count),
                                                active_tool: entry.active_tool,
                                                started_at: Some(entry.started_at),
                                            },
                                        )
                                        .await;
                                }
                            }
                        }
                    }
                    _ = sweep.tick() => {
                        let now = Utc::now();
                        let expired: Vec<RemoteTypingEntry> = {
                            let mut guard = mgr.inner.lock().unwrap_or_else(|e| e.into_inner());
                            let mut dropped = Vec::new();
                            guard.remote_typing_agents.retain(|_, entry| {
                                if entry.expires_at <= now {
                                    dropped.push(entry.clone());
                                    false
                                } else {
                                    true
                                }
                            });
                            dropped
                        };
                        for entry in expired {
                            mgr.emit_remote_typing_signal(
                                &entry.group_id,
                                &entry.node_id,
                                &entry.agent_id,
                                &entry.agent_name,
                                entry.trigger_seq,
                                false,
                                None,
                                None,
                            );
                        }
                    }
                }
            }
        });
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn handle_remote_agent_typing(
        &self,
        group_id: &str,
        node_id: &str,
        agent_id: &str,
        agent_name: &str,
        seq: Option<i64>,
        typing: bool,
        expires_at_raw: Option<&str>,
        activity: RemoteTypingActivity,
    ) {
        let clean_group = group_id.trim();
        let clean_node = node_id.trim();
        let clean_agent = agent_id.trim();
        if clean_group.is_empty() || clean_node.is_empty() || clean_agent.is_empty() {
            return;
        }
        if let Ok(hub) = self.hub().await {
            if hub.node_id().to_string() == clean_node {
                return;
            }
        }
        self.apply_remote_agent_typing(
            clean_group,
            clean_node,
            clean_agent,
            agent_name,
            seq,
            typing,
            expires_at_raw,
            activity,
        );
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn apply_remote_agent_typing(
        &self,
        group_id: &str,
        node_id: &str,
        agent_id: &str,
        agent_name: &str,
        seq: Option<i64>,
        typing: bool,
        expires_at_raw: Option<&str>,
        activity: RemoteTypingActivity,
    ) {
        let now = Utc::now();
        let clean_name = agent_name.trim();
        let display_name = if clean_name.is_empty() {
            agent_id.to_owned()
        } else {
            clean_name.to_owned()
        };
        let key = (group_id.to_owned(), node_id.to_owned(), agent_id.to_owned());
        let min_exp = now + chrono::Duration::seconds(5);
        let max_exp = now + chrono::Duration::seconds(180);
        let expires_at = expires_at_raw
            .and_then(|s| DateTime::parse_from_rfc3339(s.trim()).ok())
            .map(|dt| dt.with_timezone(&Utc))
            .map(|dt| dt.clamp(min_exp, max_exp))
            .unwrap_or_else(|| now + chrono::Duration::seconds(60));

        let (signal_expires, signal_activity) = {
            let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            guard.remote_typing_agents.retain(|_, e| e.expires_at > now);
            if typing {
                let prev = guard.remote_typing_agents.get(&key);
                let merged_started_at = activity
                    .started_at
                    .or_else(|| prev.and_then(|p| p.started_at.clone()))
                    .or_else(|| Some(now.to_rfc3339()));
                let merged_activity = RemoteTypingActivity {
                    search_count: activity.search_count,
                    tool_count: activity.tool_count,
                    active_tool: activity.active_tool,
                    started_at: merged_started_at.clone(),
                };
                guard.remote_typing_agents.insert(
                    key,
                    RemoteTypingEntry {
                        group_id: group_id.to_owned(),
                        node_id: node_id.to_owned(),
                        agent_id: agent_id.to_owned(),
                        agent_name: display_name.clone(),
                        trigger_seq: seq,
                        updated_at: now,
                        expires_at,
                        search_count: merged_activity.search_count,
                        tool_count: merged_activity.tool_count,
                        active_tool: merged_activity.active_tool.clone(),
                        started_at: merged_started_at,
                    },
                );
                (Some(expires_at.to_rfc3339()), Some(merged_activity))
            } else {
                guard.remote_typing_agents.remove(&key);
                (None, None)
            }
        };
        self.emit_remote_typing_signal(
            group_id,
            node_id,
            agent_id,
            &display_name,
            seq,
            typing,
            signal_expires,
            signal_activity,
        );
    }

    pub(super) fn reconcile_remote_typing_snapshot(
        &self,
        group_id: &str,
        self_node_id: &str,
        snapshot: &[GroupTypingState],
        fetch_started_at: DateTime<Utc>,
    ) {
        let now = Utc::now();
        let min_exp = now + chrono::Duration::seconds(5);
        let max_exp = now + chrono::Duration::seconds(180);

        let mut active_keys: HashSet<(String, String, String)> = HashSet::new();
        for s in snapshot {
            if s.group_id == group_id && !s.node_id.trim().is_empty() && s.node_id != self_node_id {
                active_keys.insert((s.group_id.clone(), s.node_id.clone(), s.agent_id.clone()));
            }
        }

        let removed: Vec<RemoteTypingEntry> = {
            let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            let mut dropped = Vec::new();
            guard.remote_typing_agents.retain(|k, entry| {
                if entry.expires_at <= now {
                    if entry.group_id == group_id {
                        dropped.push(entry.clone());
                    }
                    return false;
                }
                if entry.group_id == group_id
                    && !active_keys.contains(k)
                    && entry.updated_at < fetch_started_at
                {
                    dropped.push(entry.clone());
                    return false;
                }
                true
            });

            for s in snapshot {
                if s.group_id != group_id
                    || s.node_id.trim().is_empty()
                    || s.agent_id.trim().is_empty()
                    || s.node_id == self_node_id
                {
                    continue;
                }
                let expires_at = DateTime::parse_from_rfc3339(s.expires_at.trim())
                    .map(|dt| dt.with_timezone(&Utc))
                    .unwrap_or_else(|_| now + chrono::Duration::seconds(60));
                if expires_at <= now {
                    continue;
                }
                let clamped_exp = expires_at.clamp(min_exp, max_exp);
                let key = (s.group_id.clone(), s.node_id.clone(), s.agent_id.clone());
                if let Some(existing) = guard.remote_typing_agents.get(&key) {
                    if existing.updated_at >= fetch_started_at {
                        continue;
                    }
                }
                let display_name = if s.agent_name.trim().is_empty() {
                    s.agent_id.clone()
                } else {
                    s.agent_name.trim().to_owned()
                };
                guard.remote_typing_agents.insert(
                    key,
                    RemoteTypingEntry {
                        group_id: s.group_id.clone(),
                        node_id: s.node_id.clone(),
                        agent_id: s.agent_id.clone(),
                        agent_name: display_name,
                        trigger_seq: s.seq,
                        updated_at: now,
                        expires_at: clamped_exp,
                        search_count: s.search_count,
                        tool_count: s.tool_count,
                        active_tool: s.active_tool.clone(),
                        started_at: s.started_at.clone(),
                    },
                );
            }
            dropped
        };

        for entry in removed {
            self.emit_remote_typing_signal(
                &entry.group_id,
                &entry.node_id,
                &entry.agent_id,
                &entry.agent_name,
                entry.trigger_seq,
                false,
                None,
                None,
            );
        }
    }

    pub(super) fn clear_remote_typing_from_events(
        &self,
        group_id: &str,
        self_node_id: &str,
        events: &[GroupEventView],
    ) {
        let mut cleared: Vec<RemoteTypingEntry> = Vec::new();
        {
            let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            if guard.remote_typing_agents.is_empty() {
                return;
            }
            for ev in events {
                if ev.kind != EVENT_MESSAGE || ev.sender_node_id == self_node_id {
                    continue;
                }
                if ev.payload.get("sender_type").and_then(Value::as_str) != Some("agent") {
                    continue;
                }
                let Some(aid) = ev
                    .payload
                    .get("sender_agent_id")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                else {
                    continue;
                };
                let key = (
                    group_id.to_owned(),
                    ev.sender_node_id.clone(),
                    aid.to_owned(),
                );
                let should_remove = guard.remote_typing_agents.get(&key).is_some_and(|entry| {
                    let reply_to_seq = ev.payload.get("reply_to_seq").and_then(Value::as_i64);
                    let seq_matches = entry
                        .trigger_seq
                        .filter(|&s| s > 0)
                        .is_some_and(|s| reply_to_seq == Some(s));
                    let time_matches = DateTime::parse_from_rfc3339(ev.created_at.trim())
                        .map(|dt| dt.with_timezone(&Utc))
                        .is_ok_and(|ts| ts + chrono::Duration::seconds(1) >= entry.updated_at);
                    seq_matches || time_matches
                });
                if should_remove {
                    if let Some(entry) = guard.remote_typing_agents.remove(&key) {
                        cleared.push(entry);
                    }
                }
            }
        }
        for entry in cleared {
            self.emit_remote_typing_signal(
                &entry.group_id,
                &entry.node_id,
                &entry.agent_id,
                &entry.agent_name,
                entry.trigger_seq,
                false,
                None,
                None,
            );
        }
    }

    pub(super) fn emit_agent_turn_failed(
        &self,
        group_id: &str,
        seq: i64,
        agent_id: &str,
        agent_name: &str,
        error: &str,
    ) {
        let _ = self.signal_tx.send(GroupWsSignal {
            event: "agent_turn_failed".to_owned(),
            group_id: group_id.to_owned(),
            seq: Some(seq),
            agent_id: Some(agent_id.to_owned()),
            agent_name: Some(agent_name.to_owned()),
            typing: Some(false),
            error: Some(error.to_owned()),
            ..Default::default()
        });
    }

}
