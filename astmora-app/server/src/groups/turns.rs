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
    pub(super) fn enqueue_and_spawn_agent_turn(&self, pending: PendingAgentTurn) {
        let seen_key = format!("{}:{}", pending.group_id, pending.agent_id);
        let should_spawn = {
            let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            Self::upsert_pending_locked(&mut guard.persisted, pending.clone());
            self.save_persisted(&guard.persisted);
            if guard.shutting_down {
                false
            } else if let Some(&running_seq) = guard.in_flight_agent_turns.get(&seen_key) {
                if running_seq == pending.trigger_seq && pending.must_reply {
                    drop(guard);
                    self.emit_agent_typing_for_seq(
                        &pending.group_id,
                        &pending.agent_id,
                        &pending.agent_name,
                        Some(pending.trigger_seq),
                        true,
                    );
                    return;
                }
                false
            } else {
                guard
                    .in_flight_agent_turns
                    .insert(seen_key.clone(), pending.trigger_seq);
                guard.active_turn_count += 1;
                true
            }
        };
        if !should_spawn {
            return;
        }
        let mgr = self.clone();
        tokio::spawn(async move {
            mgr.run_agent_turn_worker(seen_key, pending).await;
        });
    }

    pub(super) async fn run_agent_turn_worker(&self, seen_key: String, initial: PendingAgentTurn) {
        let mut guard_token = InFlightTurnGuard {
            mgr: self.clone(),
            seen_key: seen_key.clone(),
            group_id: initial.group_id.clone(),
            agent_id: initial.agent_id.clone(),
            agent_name: initial.agent_name.clone(),
            trigger_seq: initial.trigger_seq,
        };
        let mut current = initial;
        let mut processed_seqs: HashSet<i64> = HashSet::new();

        loop {
            if !current.force {
                // Short debounce window coalesces rapid back-to-back messages into one turn.
                tokio::time::sleep(Duration::from_millis(200)).await;
                if self.is_shutting_down() {
                    break;
                }
            }

            let batch: Vec<PendingAgentTurn> = {
                let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
                let mut collected: Vec<PendingAgentTurn> = guard
                    .persisted
                    .pending_agent_turns
                    .iter()
                    .filter(|p| {
                        p.group_id == current.group_id
                            && p.agent_id == current.agent_id
                            && !processed_seqs.contains(&p.trigger_seq)
                            && !is_pending_expired(p)
                            && p.attempts < MAX_AUTO_ATTEMPTS
                    })
                    .cloned()
                    .collect();
                if !collected
                    .iter()
                    .any(|p| p.trigger_seq == current.trigger_seq)
                    && !processed_seqs.contains(&current.trigger_seq)
                {
                    collected.push(current.clone());
                }
                collected.sort_by_key(|p| p.trigger_seq);
                if let Some(last) = collected.last() {
                    guard
                        .in_flight_agent_turns
                        .insert(seen_key.clone(), last.trigger_seq);
                }
                collected
            };

            if let Some(last) = batch.last() {
                for p in &batch {
                    processed_seqs.insert(p.trigger_seq);
                }
                guard_token.group_id = last.group_id.clone();
                guard_token.agent_id = last.agent_id.clone();
                guard_token.agent_name = last.agent_name.clone();
                guard_token.trigger_seq = last.trigger_seq;

                let must_reply = batch.iter().any(|p| p.must_reply);
                self.run_batched_agent_turn(batch).await;

                if must_reply {
                    self.emit_agent_typing_for_seq(
                        &guard_token.group_id,
                        &guard_token.agent_id,
                        &guard_token.agent_name,
                        Some(guard_token.trigger_seq),
                        false,
                    );
                }
            }

            let next_opt = {
                let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
                if guard.shutting_down {
                    None
                } else {
                    let next = guard
                        .persisted
                        .pending_agent_turns
                        .iter()
                        .filter(|p| {
                            p.group_id == guard_token.group_id
                                && p.agent_id == guard_token.agent_id
                                && !processed_seqs.contains(&p.trigger_seq)
                                && !is_pending_expired(p)
                                && p.attempts < MAX_AUTO_ATTEMPTS
                        })
                        .min_by_key(|p| p.trigger_seq)
                        .cloned();
                    if let Some(ref n) = next {
                        guard
                            .in_flight_agent_turns
                            .insert(seen_key.clone(), n.trigger_seq);
                    }
                    next
                }
            };
            match next_opt {
                Some(next) => current = next,
                None => break,
            }
        }
        drop(guard_token);
    }

    pub(super) async fn load_events_for_batch(
        &self,
        group_id: &str,
        min_seq_exclusive: i64,
        max_seq_inclusive: i64,
        trigger_seqs: &[i64],
    ) -> Result<Vec<GroupEventView>, String> {
        let mut events = if is_local_group_id(group_id) {
            self.local_store().list_events_range(
                group_id,
                min_seq_exclusive,
                max_seq_inclusive,
                200,
            )?
        } else {
            let mut cached = self.enhanced_store().list_cached_events_range(
                group_id,
                min_seq_exclusive,
                max_seq_inclusive,
                200,
            )?;
            let missing_trigger = trigger_seqs
                .iter()
                .any(|ts| !cached.iter().any(|ev| ev.seq == *ts));
            if missing_trigger {
                let _ = self.sync_group_incremental(group_id).await;
                cached = self.enhanced_store().list_cached_events_range(
                    group_id,
                    min_seq_exclusive,
                    max_seq_inclusive,
                    200,
                )?;
            }
            if trigger_seqs
                .iter()
                .any(|ts| !cached.iter().any(|ev| ev.seq == *ts))
            {
                let page = self
                    .list_events_page_readonly(
                        group_id,
                        min_seq_exclusive,
                        Some(max_seq_inclusive + 1),
                        200,
                    )
                    .await?;
                cached = page.events;
            }
            cached
        };

        let existing_seqs: HashSet<i64> = events.iter().map(|e| e.seq).collect();
        let mut extra_seqs: Vec<i64> = Vec::new();
        for ev in &events {
            if trigger_seqs.contains(&ev.seq) {
                if let Some(rseq) = event_reply_to_seq(ev) {
                    if rseq > 0 && !existing_seqs.contains(&rseq) && !extra_seqs.contains(&rseq) {
                        extra_seqs.push(rseq);
                    }
                }
            }
        }
        if !extra_seqs.is_empty() {
            let extra = if is_local_group_id(group_id) {
                self.local_store()
                    .list_events_by_seqs(group_id, &extra_seqs)
                    .unwrap_or_default()
            } else {
                self.enhanced_store()
                    .list_cached_events_by_seqs(group_id, &extra_seqs)
                    .unwrap_or_default()
            };
            events.extend(extra);
            events.sort_by_key(|e| e.seq);
            events.dedup_by_key(|e| e.seq);
        }
        Ok(events)
    }

    pub(super) async fn run_batched_agent_turn(&self, mut batch: Vec<PendingAgentTurn>) {
        if batch.is_empty() {
            return;
        }
        batch.sort_by_key(|p| p.trigger_seq);
        let group_id = batch[0].group_id.clone();
        let agent_id = batch[0].agent_id.clone();
        let trigger_seqs: Vec<i64> = batch.iter().map(|p| p.trigger_seq).collect();
        let min_trigger_seq = batch.first().map(|p| p.trigger_seq).unwrap_or(0);
        let max_trigger_seq = batch.last().map(|p| p.trigger_seq).unwrap_or(0);
        let must_reply = batch.iter().any(|p| p.must_reply);
        let force = batch.iter().any(|p| p.force);

        let mut trigger_reasons: Vec<String> = Vec::new();
        let mut chain_actors: Vec<String> = Vec::new();
        let mut chain_depth = 1u32;
        for p in &batch {
            chain_depth = chain_depth.max(p.chain_depth);
            for r in &p.trigger_reasons {
                if !trigger_reasons.iter().any(|x| x == r) {
                    trigger_reasons.push(r.clone());
                }
            }
            for a in &p.chain_actors {
                if !chain_actors.iter().any(|x| x == a) {
                    chain_actors.push(a.clone());
                }
            }
        }

        {
            let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            let seen_key = format!("{group_id}:{agent_id}");
            guard
                .in_flight_turn_chains
                .insert(seen_key, (chain_depth, chain_actors.clone()));
        }

        let Some(runtime) = self.attached_runtime() else {
            self.remove_pending_turn(&group_id, &agent_id, max_trigger_seq);
            return;
        };
        let self_node_id = match self.effective_self_node_id_for_group(&group_id).await {
            Ok(id) => id,
            Err(_) => {
                if self.is_shutting_down() {
                    return;
                }
                self.record_batch_failure(&batch, "未连接到协作中继 Hub")
                    .await;
                return;
            }
        };

        if must_reply {
            self.emit_agent_typing_for_seq(
                &group_id,
                &agent_id,
                &batch
                    .last()
                    .map(|p| p.agent_name.clone())
                    .unwrap_or_default(),
                Some(max_trigger_seq),
                true,
            );
        }

        let cursor = self
            .enhanced_store()
            .get_cursor(&group_id, &agent_id)
            .unwrap_or_default();
        let batch_prev_seen = batch.iter().map(|p| p.prev_seen).min().unwrap_or(0);
        let min_seq_exclusive = if force {
            batch_prev_seen.max(cursor.delivered_seq.min((min_trigger_seq - 1).max(0)))
        } else if cursor.delivered_seq > 0 {
            cursor.delivered_seq.min((min_trigger_seq - 1).max(0))
        } else {
            (max_trigger_seq - 20).max(0)
        };

        let events = match self
            .load_events_for_batch(&group_id, min_seq_exclusive, max_trigger_seq, &trigger_seqs)
            .await
        {
            Ok(ev) => ev,
            Err(err) => {
                if self.is_shutting_down() {
                    return;
                }
                self.record_batch_failure(&batch, &shorten_turn_error(&err))
                    .await;
                return;
            }
        };

        let present_triggers: Vec<&GroupEventView> = events
            .iter()
            .filter(|e| trigger_seqs.contains(&e.seq))
            .collect();
        if present_triggers.is_empty() {
            for seq in &trigger_seqs {
                self.remove_pending_turn(&group_id, &agent_id, *seq);
            }
            return;
        }

        if !force
            && already_has_successful_agent_reply(
                &events,
                &self_node_id,
                &agent_id,
                max_trigger_seq,
            )
        {
            let _ = self.enhanced_store().advance_cursor(
                &group_id,
                &agent_id,
                max_trigger_seq,
                Some(max_trigger_seq),
                &[],
            );
            self.clear_batch_pending_and_failed_turns(&group_id, &agent_id, &trigger_seqs);
            return;
        }

        let agent_cfg = match runtime.agents().get(&agent_id) {
            Ok(cfg) => cfg,
            Err(err) => {
                self.record_batch_failure(&batch, &shorten_turn_error(&err.to_string()))
                    .await;
                return;
            }
        };

        let fallback_name = batch
            .last()
            .map(|p| p.agent_name.trim())
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| agent_cfg.display_name().to_owned());
        let display_name =
            self.resolve_agent_group_display_name(&group_id, &agent_id, &fallback_name);
        for p in &mut batch {
            p.agent_name = display_name.clone();
        }

        let group_name = self
            .resolve_group_name(&group_id)
            .await
            .unwrap_or_else(|| group_id.clone());
        let group_agents = self.list_agents(&group_id).await.unwrap_or_default();
        let agent_display_names: HashMap<(String, String), String> = group_agents
            .iter()
            .map(|a| {
                (
                    (a.node_id.clone(), a.agent_id.clone()),
                    a.display_name().to_owned(),
                )
            })
            .collect();

        let session_id = group_window_session_id(&group_id);
        {
            let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            guard
                .session_to_group
                .insert(session_id.clone(), group_id.clone());
            for seq in &trigger_seqs {
                guard
                    .manually_stopped_turns
                    .remove(&(group_id.clone(), agent_id.clone(), *seq));
            }
        }
        if runtime
            .sessions()
            .get(&agent_id, &session_id)
            .await
            .is_err()
        {
            let mut session =
                HotSession::new_main_with_engine(&agent_cfg.id, agent_cfg.engine.clone());
            session.id = session_id.clone();
            session.goal = Some(format!("群聊接待主窗口 · {group_name}"));
            let _ = runtime.sessions().create(&session).await;
        }

        // Materialize attachments across trigger events first, then recent context, skipping
        // redundant ImageAttachment base64 payloads for file_ids already seen by this agent.
        let mut trigger_file_ids: HashSet<String> = HashSet::new();
        let mut candidate_file_ids: Vec<String> = Vec::new();
        for ev in &present_triggers {
            for fid in extract_event_file_ids(ev) {
                trigger_file_ids.insert(fid.clone());
                if !candidate_file_ids.iter().any(|x| x == &fid) && candidate_file_ids.len() < 6 {
                    candidate_file_ids.push(fid);
                }
            }
        }
        for ev in events.iter().rev() {
            for fid in extract_event_file_ids(ev) {
                if !candidate_file_ids.iter().any(|x| x == &fid) && candidate_file_ids.len() < 6 {
                    candidate_file_ids.push(fid);
                }
            }
        }

        let seen_set: HashSet<&str> = cursor.seen_file_ids.iter().map(String::as_str).collect();
        let mut newly_seen_file_ids: Vec<String> = Vec::new();
        let mut turn_images: Vec<ImageAttachment> = Vec::new();
        let mut attached_file_lines: Vec<String> = Vec::new();
        let mut file_name_map: HashMap<String, String> = HashMap::new();

        for fid in &candidate_file_ids {
            match self.materialize_group_file(&group_id, fid).await {
                Ok((meta, local_path, plain_bytes)) => {
                    file_name_map.insert(meta.id.clone(), meta.file_name.clone());
                    let already_seen = seen_set.contains(meta.id.as_str());
                    if !already_seen {
                        newly_seen_file_ids.push(meta.id.clone());
                    }
                    let mut note = String::new();
                    if meta.is_image && plain_bytes.len() <= 20 * 1024 * 1024 {
                        if already_seen && !force {
                            note.push_str("（之前已查看，跳过重复图片编码；如需可读取路径）");
                        } else if turn_images.len() < 4 {
                            turn_images.push(ImageAttachment {
                                mime_type: if meta.mime_type.starts_with("image/") {
                                    meta.mime_type.clone()
                                } else {
                                    "image/png".to_owned()
                                },
                                data_base64: B64_STD.encode(&plain_bytes),
                            });
                            note.push_str("（已作为多模态图片直接附上）");
                        }
                    }
                    if !already_seen || trigger_file_ids.contains(&meta.id) || force {
                        attached_file_lines.push(format!(
                            "- [file_id={}] {} ({}, {} bytes) -> 本机可读路径: {}{}",
                            meta.id,
                            meta.file_name,
                            meta.mime_type,
                            meta.size_bytes,
                            local_path.display(),
                            note
                        ));
                    }
                }
                Err(err) => {
                    tracing::warn!(
                        group_id = %group_id,
                        file_id = %fid,
                        error = %err,
                        "failed to materialize group file for agent turn"
                    );
                }
            }
        }

        let files_section = if attached_file_lines.is_empty() {
            String::new()
        } else {
            format!(
                "\n\n<attached_group_files>\n群消息附带文件已解密落盘：\n{}\n</attached_group_files>",
                attached_file_lines.join("\n")
            )
        };

        let prompt = build_incremental_group_prompt(&PromptBuildInput {
            group_id: &group_id,
            self_node_id: &self_node_id,
            self_agent_id: &agent_id,
            events: &events,
            trigger_seqs: &trigger_seqs,
            trigger_reasons: &trigger_reasons,
            must_reply,
            file_names: &file_name_map,
            materialized_files_section: &files_section,
            agent_display_names: &agent_display_names,
            char_budget: 0,
        });

        let mut stop_rx = self.turn_stop_tx.subscribe();
        let mut attempts = batch.last().map(|p| p.attempts).unwrap_or(0);
        while attempts < MAX_AUTO_ATTEMPTS {
            if self.is_shutting_down() {
                tracing::info!(
                    group_id = %group_id,
                    agent_id = %agent_id,
                    trigger_seq = max_trigger_seq,
                    "group agent turn paused before attempt for shutdown; kept in pending queue"
                );
                return;
            }
            {
                let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
                let stopped = trigger_seqs.iter().any(|s| {
                    guard
                        .manually_stopped_turns
                        .remove(&(group_id.clone(), agent_id.clone(), *s))
                });
                if stopped {
                    return;
                }
            }
            attempts += 1;
            let last_error = batch.last().and_then(|p| p.last_error.clone());
            for p in &mut batch {
                p.attempts = attempts;
            }
            self.update_batch_pending_state(
                &group_id,
                &agent_id,
                &trigger_seqs,
                attempts,
                last_error,
            );

            sanitize_interrupted_group_session(&runtime, &agent_id, &session_id).await;

            let key = (agent_id.clone(), session_id.clone());
            let direct_guard = {
                {
                    let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
                    guard.direct_turn_active.insert(key.clone());
                    guard.active_turn_must_reply.insert(key.clone(), must_reply);
                    guard.skipped_turn_reasons.remove(&key);
                }
                DirectTurnGuard {
                    mgr: self.clone(),
                    key: key.clone(),
                }
            };

            let turn_res = runtime
                .run_turn(
                    TurnRequest {
                        agent_id: agent_id.clone(),
                        session_id: session_id.clone(),
                        message: prompt.clone(),
                        images: turn_images.clone(),
                        model_override: None,
                    },
                    None,
                )
                .await;

            let skip_reason = {
                let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
                guard.active_turn_must_reply.remove(&key);
                let skipped = guard.skipped_turn_reasons.remove(&key);
                if let Ok(ref outcome) = turn_res {
                    if let Some(aseq) = outcome.assistant_seq {
                        if guard.posted_assistant_seqs.len() > 256 {
                            guard.posted_assistant_seqs.clear();
                        }
                        guard.posted_assistant_seqs.insert((
                            agent_id.clone(),
                            session_id.clone(),
                            aseq,
                        ));
                    }
                }
                skipped
            };
            drop(direct_guard);

            let err_str = match turn_res {
                Ok(outcome) => {
                    let reply = outcome.content.trim().to_owned();
                    let silent_consumed = skip_reason.is_some()
                        || (!must_reply && (reply.is_empty() || is_silent_skip_reply(&reply)));
                    if silent_consumed {
                        tracing::debug!(
                            group_id = %group_id,
                            agent_id = %agent_id,
                            trigger_seq = max_trigger_seq,
                            skip_reason = ?skip_reason,
                            "group agent silently consumed non-mention trigger"
                        );
                        let _ = self.enhanced_store().advance_cursor(
                            &group_id,
                            &agent_id,
                            max_trigger_seq,
                            None,
                            &newly_seen_file_ids,
                        );
                        self.clear_batch_pending_and_failed_turns(
                            &group_id,
                            &agent_id,
                            &trigger_seqs,
                        );
                        return;
                    } else if reply.is_empty() {
                        "模型返回了空内容".to_owned()
                    } else {
                        let attached_ids = self
                            .collect_and_upload_reply_exports(&group_id, &agent_id, &reply)
                            .await;
                        // 受控一跳 @ 接力（工单 #81）：直接群回合与后台 fork 回调共用同一防环规则。
                        let max_relay_depth = self
                            .enhanced_store()
                            .get_agent_settings(&group_id, &agent_id)
                            .map(|s| s.max_chain_depth.clamp(1, 10))
                            .unwrap_or(DEFAULT_MAX_AGENT_CHAIN_DEPTH);
                        let relay_agents = self.list_agents(&group_id).await.unwrap_or_default();
                        let relay_mentions = build_relay_mentions(
                            &reply,
                            &self_node_id,
                            &agent_id,
                            chain_depth,
                            &chain_actors,
                            &relay_agents,
                            max_relay_depth,
                        );
                        let mut payload = json!({
                            "sender_type": "agent",
                            "sender_agent_id": agent_id,
                            "sender_agent_name": display_name,
                            "sender_agent_nickname": display_name,
                            "reply_to_seq": max_trigger_seq,
                            "trigger_chain_depth": chain_depth,
                            "trigger_chain_actors": chain_actors,
                        });
                        if !attached_ids.is_empty() {
                            if let Value::Object(ref mut m) = payload {
                                m.insert("file_ids".to_owned(), json!(attached_ids));
                            }
                        }
                        match self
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
                            .await
                        {
                            Ok(_) => {
                                let _ = self.enhanced_store().advance_cursor(
                                    &group_id,
                                    &agent_id,
                                    max_trigger_seq,
                                    Some(max_trigger_seq),
                                    &newly_seen_file_ids,
                                );
                                self.clear_batch_pending_and_failed_turns(
                                    &group_id,
                                    &agent_id,
                                    &trigger_seqs,
                                );
                                return;
                            }
                            Err(post_err) => post_err,
                        }
                    }
                }
                Err(err) => err.to_string(),
            };

            {
                let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
                let stopped = trigger_seqs.iter().any(|s| {
                    guard
                        .manually_stopped_turns
                        .remove(&(group_id.clone(), agent_id.clone(), *s))
                });
                if stopped {
                    tracing::info!(
                        group_id = %group_id,
                        agent_id = %agent_id,
                        trigger_seq = max_trigger_seq,
                        "group agent turn manually stopped; skipping retry"
                    );
                    return;
                }
            }

            if self.is_shutting_down() {
                let err_msg = Some("服务重启中断，等待自动恢复".to_owned());
                self.update_batch_pending_state(
                    &group_id,
                    &agent_id,
                    &trigger_seqs,
                    attempts.saturating_sub(1),
                    err_msg,
                );
                return;
            }

            let short_err = shorten_turn_error(&err_str);
            let can_retry = attempts < MAX_AUTO_ATTEMPTS && is_retryable_turn_error(&err_str);
            if can_retry {
                self.update_batch_pending_state(
                    &group_id,
                    &agent_id,
                    &trigger_seqs,
                    attempts,
                    Some(short_err.clone()),
                );
                let idx = (attempts - 1).min((RETRY_BACKOFF_SECS.len() - 1) as u32) as usize;
                let delay_secs = RETRY_BACKOFF_SECS[idx];
                tracing::warn!(
                    group_id = %group_id,
                    agent_id = %agent_id,
                    trigger_seq = max_trigger_seq,
                    attempt = attempts,
                    delay_secs,
                    error = %short_err,
                    "group agent turn failed; scheduling automatic retry"
                );
                tokio::select! {
                    changed = stop_rx.changed() => {
                        if changed.is_err() || *stop_rx.borrow() || self.is_shutting_down() {
                            return;
                        }
                    }
                    _ = tokio::time::sleep(Duration::from_secs(delay_secs)) => {}
                }
            } else {
                self.record_batch_failure(&batch, &short_err).await;
                return;
            }
        }
    }

}
