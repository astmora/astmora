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
    pub(super) fn decrypt_file_view(&self, group_id: &str, raw: GroupFileView) -> DecryptedGroupFile {
        let key_opt = self.group_key_for(group_id);
        let e2ee_meta = raw.meta.get("e2ee_meta");
        let is_encrypted = e2ee_meta.is_some() || raw.meta.get("e2ee_file").is_some();

        let (file_name, mime_type, size_bytes, sha256, locked) = if let Some(enc_meta) = e2ee_meta {
            if let Some(ref key_b64) = key_opt {
                match decrypt_group_body(group_id, key_b64, enc_meta).and_then(|json_str| {
                    serde_json::from_str::<Value>(&json_str).map_err(|e| e.to_string())
                }) {
                    Ok(meta_val) => {
                        let name = meta_val
                            .get("file_name")
                            .and_then(Value::as_str)
                            .map(sanitize_group_filename)
                            .unwrap_or_else(|| format!("{}.bin", raw.id));
                        let mime = meta_val
                            .get("mime_type")
                            .and_then(Value::as_str)
                            .unwrap_or("application/octet-stream")
                            .to_owned();
                        let size = meta_val
                            .get("size_bytes")
                            .and_then(Value::as_u64)
                            .unwrap_or(raw.size_bytes);
                        let orig_sha = meta_val
                            .get("orig_sha256")
                            .and_then(Value::as_str)
                            .unwrap_or(&raw.sha256)
                            .to_owned();
                        (name, mime, size, orig_sha, false)
                    }
                    Err(_) => (
                        "加密文件（解密失败）".to_owned(),
                        "application/octet-stream".to_owned(),
                        raw.size_bytes,
                        raw.sha256.clone(),
                        true,
                    ),
                }
            } else {
                (
                    "加密文件（缺少群密钥）".to_owned(),
                    "application/octet-stream".to_owned(),
                    raw.size_bytes,
                    raw.sha256.clone(),
                    true,
                )
            }
        } else {
            let name = if raw.file_name.trim().is_empty() {
                format!("{}.bin", raw.id)
            } else {
                sanitize_group_filename(&raw.file_name)
            };
            let mime = if raw.mime_type.trim().is_empty() {
                "application/octet-stream".to_owned()
            } else {
                raw.mime_type.clone()
            };
            (name, mime, raw.size_bytes, raw.sha256.clone(), false)
        };

        let is_image = !locked && is_image_mime(&mime_type, &file_name);
        DecryptedGroupFile {
            id: raw.id,
            group_id: raw.group_id,
            uploader_node_id: raw.uploader_node_id,
            uploader_name: raw.uploader_name,
            file_name,
            mime_type,
            size_bytes,
            sha256,
            storage_backend: raw.storage_backend,
            message_seq: raw.message_seq,
            created_at: raw.created_at,
            is_image,
            encrypted: is_encrypted,
            locked,
        }
    }

    pub(super) async fn enrich_events_with_files(&self, group_id: &str, events: &mut [GroupEventView]) {
        let has_any = events
            .iter()
            .any(|ev| !extract_event_file_ids(ev).is_empty());
        if !has_any {
            return;
        }
        let Ok(page) = self.list_group_files(group_id, 300).await else {
            return;
        };
        let by_id: HashMap<String, DecryptedGroupFile> =
            page.files.into_iter().map(|f| (f.id.clone(), f)).collect();
        for ev in events.iter_mut() {
            let fids = extract_event_file_ids(ev);
            if fids.is_empty() {
                continue;
            }
            let enriched: Vec<Value> = fids
                .iter()
                .map(|fid| {
                    if let Some(f) = by_id.get(fid) {
                        json!({
                            "id": f.id,
                            "file_name": f.file_name,
                            "mime_type": f.mime_type,
                            "size_bytes": f.size_bytes,
                            "is_image": f.is_image,
                            "locked": f.locked,
                        })
                    } else {
                        json!({
                            "id": fid,
                            "file_name": "文件已删除",
                            "mime_type": "application/octet-stream",
                            "size_bytes": 0,
                            "is_image": false,
                            "deleted": true,
                        })
                    }
                })
                .collect();
            if let Value::Object(ref mut map) = ev.payload {
                map.insert("files".to_owned(), Value::Array(enriched));
            }
        }
    }

    pub async fn list_group_files(
        &self,
        group_id: &str,
        limit: u32,
    ) -> Result<DecryptedGroupFilesPage, String> {
        if is_local_group_id(group_id) {
            let rows = self.local_store().list_files(group_id, limit)?;
            let files = rows
                .into_iter()
                .map(|row| {
                    let is_image = is_image_mime(&row.mime_type, &row.file_name);
                    DecryptedGroupFile {
                        id: row.id,
                        group_id: row.group_id,
                        uploader_node_id: row.uploader_node_id,
                        uploader_name: row.uploader_name,
                        file_name: row.file_name,
                        mime_type: row.mime_type,
                        size_bytes: row.size_bytes,
                        sha256: row.sha256,
                        storage_backend: "local".to_owned(),
                        message_seq: row.message_seq,
                        created_at: row.created_at,
                        is_image,
                        encrypted: false,
                        locked: false,
                    }
                })
                .collect();
            return Ok(DecryptedGroupFilesPage {
                group_id: group_id.to_owned(),
                storage_backend: "local".to_owned(),
                files,
            });
        }
        let hub = self.hub().await?;
        let resp = hub
            .list_group_files(group_id, limit.clamp(1, 500))
            .await
            .map_err(|e| format!("读取群空间文件失败：{e}"))?;
        let files = resp
            .files
            .into_iter()
            .map(|f| self.decrypt_file_view(group_id, f))
            .collect();
        Ok(DecryptedGroupFilesPage {
            group_id: resp.group_id,
            storage_backend: resp.storage_backend,
            files,
        })
    }

    pub async fn upload_group_file(
        &self,
        group_id: &str,
        plain_bytes: Vec<u8>,
        raw_file_name: &str,
        raw_mime_type: &str,
        message_seq: Option<i64>,
    ) -> Result<DecryptedGroupFile, String> {
        if plain_bytes.is_empty() {
            return Err("不能上传空文件".to_owned());
        }
        if is_local_group_id(group_id) {
            let _ = self.local_store().get_group(group_id)?;
            let safe_name = sanitize_group_filename(raw_file_name);
            let mime_type = if raw_mime_type.trim().is_empty() {
                "application/octet-stream".to_owned()
            } else {
                raw_mime_type.trim().chars().take(128).collect()
            };
            let orig_size = plain_bytes.len() as u64;
            let orig_sha = sha256_bytes_hex(&plain_bytes);
            let file_id = format!("lgf_{}", &Uuid::new_v4().simple().to_string()[..12]);
            let rel_path = format!("{file_id}_{safe_name}");
            let space_dir = self.group_space_dir(group_id);
            tokio::fs::create_dir_all(&space_dir)
                .await
                .map_err(|e| format!("创建本地群空间目录失败：{e}"))?;
            tokio::fs::write(space_dir.join(&rel_path), &plain_bytes)
                .await
                .map_err(|e| format!("写入本地群空间文件失败：{e}"))?;
            let dev_name = self.local_device_label().await;
            let now = Utc::now().to_rfc3339();
            let row = LocalGroupFileRow {
                id: file_id.clone(),
                group_id: group_id.to_owned(),
                uploader_node_id: LOCAL_NODE_ID.to_owned(),
                uploader_name: dev_name.clone(),
                file_name: safe_name.clone(),
                mime_type: mime_type.clone(),
                size_bytes: orig_size,
                sha256: orig_sha.clone(),
                local_rel_path: rel_path,
                message_seq,
                created_at: now.clone(),
            };
            self.local_store().insert_file(&row)?;
            self.emit_signal("updated", group_id, None);
            return Ok(DecryptedGroupFile {
                id: file_id,
                group_id: group_id.to_owned(),
                uploader_node_id: LOCAL_NODE_ID.to_owned(),
                uploader_name: dev_name,
                file_name: safe_name.clone(),
                mime_type: mime_type.clone(),
                size_bytes: orig_size,
                sha256: orig_sha,
                storage_backend: "local".to_owned(),
                message_seq,
                created_at: now,
                is_image: is_image_mime(&mime_type, &safe_name),
                encrypted: false,
                locked: false,
            });
        }
        let hub = self.hub().await?;
        let safe_name = sanitize_group_filename(raw_file_name);
        let mime_type = if raw_mime_type.trim().is_empty() {
            "application/octet-stream".to_owned()
        } else {
            raw_mime_type.trim().chars().take(128).collect()
        };
        let orig_size = plain_bytes.len() as u64;
        let orig_sha = sha256_bytes_hex(&plain_bytes);

        let (wire_bytes, meta_req) = if let Some(key_b64) = self.group_key_for(group_id) {
            let (ct, file_nonce) = encrypt_group_bytes(group_id, &key_b64, &plain_bytes)?;
            let meta_plain = json!({
                "file_name": safe_name,
                "mime_type": mime_type,
                "size_bytes": orig_size,
                "orig_sha256": orig_sha,
            })
            .to_string();
            let e2ee_meta = encrypt_group_body(group_id, &key_b64, &meta_plain)?;
            (
                ct,
                UploadGroupFileMeta {
                    file_name: E2EE_PLACEHOLDER_BODY.to_owned(),
                    mime_type: "application/octet-stream".to_owned(),
                    meta: json!({
                        "e2ee_file": {
                            "v": 1,
                            "alg": "aes-256-gcm",
                            "nonce": file_nonce,
                        },
                        "e2ee_meta": e2ee_meta,
                    }),
                    message_seq,
                },
            )
        } else {
            (
                plain_bytes.clone(),
                UploadGroupFileMeta {
                    file_name: safe_name.clone(),
                    mime_type: mime_type.clone(),
                    meta: json!({ "orig_sha256": orig_sha }),
                    message_seq,
                },
            )
        };

        let uploaded = hub
            .upload_group_file(group_id, wire_bytes, &meta_req)
            .await
            .map_err(|e| format!("上传群空间文件失败：{e}"))?;
        let decrypted = self.decrypt_file_view(group_id, uploaded);

        // Warm local decrypted cache so preview & @agent turns are instant
        let _ = self
            .cache_decrypted_group_file(group_id, &decrypted, &plain_bytes)
            .await;
        self.emit_signal("updated", group_id, None);
        Ok(decrypted)
    }

    pub(super) async fn cache_decrypted_group_file(
        &self,
        group_id: &str,
        meta: &DecryptedGroupFile,
        plain_bytes: &[u8],
    ) -> Result<PathBuf, String> {
        let cache_dir = self.group_space_dir(group_id);
        tokio::fs::create_dir_all(&cache_dir)
            .await
            .map_err(|e| format!("创建群空间本地目录失败：{e}"))?;
        let safe_name = sanitize_group_filename(&meta.file_name);
        let rel_path = format!("{}_{}", meta.id, safe_name);
        let local_path = cache_dir.join(&rel_path);
        tokio::fs::write(&local_path, plain_bytes)
            .await
            .map_err(|e| format!("写入群空间本地缓存失败：{e}"))?;
        if !meta.locked {
            let meta_path = file_meta_cache_path(&cache_dir, &meta.id);
            if let Some(parent) = meta_path.parent() {
                let _ = tokio::fs::create_dir_all(parent).await;
            }
            if let Ok(raw_json) = serde_json::to_vec(&CachedGroupFileMeta {
                meta: meta.clone(),
                local_rel_path: rel_path,
            }) {
                let _ = tokio::fs::write(&meta_path, raw_json).await;
            }
        }
        Ok(local_path)
    }

    pub async fn upload_local_path_to_group_space(
        &self,
        group_id: &str,
        local_path: &Path,
        custom_name: Option<&str>,
        stage_for_agent: Option<&str>,
    ) -> Result<DecryptedGroupFile, String> {
        const MAX_LOCAL_UPLOAD_BYTES: u64 = 100 * 1024 * 1024;
        if is_sensitive_local_path(local_path) {
            return Err("拒绝上传系统或敏感凭据路径文件".to_owned());
        }
        let meta = tokio::fs::metadata(local_path)
            .await
            .map_err(|e| format!("无法读取本机文件 {}: {e}", local_path.display()))?;
        if !meta.is_file() {
            return Err(format!("{} 不是普通文件", local_path.display()));
        }
        if meta.len() == 0 {
            return Err("不能上传空文件".to_owned());
        }
        if meta.len() > MAX_LOCAL_UPLOAD_BYTES {
            return Err(format!("文件体积超限（{} bytes > 100 MiB）", meta.len()));
        }
        let bytes = tokio::fs::read(local_path)
            .await
            .map_err(|e| format!("读取本机文件失败：{e}"))?;
        let default_name = local_path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("export.bin");
        let file_name = custom_name
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(default_name);
        let mime = infer_mime_from_filename(file_name);
        let uploaded = self
            .upload_group_file(group_id, bytes, file_name, mime, None)
            .await?;
        if let Some(agent_id) = stage_for_agent.map(str::trim).filter(|s| !s.is_empty()) {
            let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            let list = guard
                .staged_agent_uploads
                .entry((group_id.to_owned(), agent_id.to_owned()))
                .or_default();
            if !list.iter().any(|(id, _)| id == &uploaded.id) && list.len() < 12 {
                list.push((uploaded.id.clone(), uploaded.sha256.clone()));
            }
        }
        Ok(uploaded)
    }

    /// Drains any files explicitly uploaded via `group_upload_file` during the turn AND
    /// automatically E2EE-uploads any newly exported local deliverable files referenced in
    /// the agent's reply text so every group member can download them directly from the
    /// chat bubble and Group Space.
    pub(super) async fn collect_and_upload_reply_exports(
        &self,
        group_id: &str,
        agent_id: &str,
        reply: &str,
    ) -> Vec<String> {
        let mut file_ids: Vec<String> = Vec::new();
        let mut seen_shas: HashSet<String> = HashSet::new();
        {
            let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(staged) = guard
                .staged_agent_uploads
                .remove(&(group_id.to_owned(), agent_id.to_owned()))
            {
                for (fid, sha) in staged {
                    if !file_ids.iter().any(|x| x == &fid) {
                        file_ids.push(fid);
                    }
                    if !sha.is_empty() {
                        seen_shas.insert(sha);
                    }
                }
            }
        }

        if !self.policy_for(group_id).auto_upload_exports {
            return file_ids;
        }

        let cache_dir = self.group_space_dir(group_id);
        let cache_dir_canon = tokio::fs::canonicalize(&cache_dir)
            .await
            .unwrap_or(cache_dir);
        let mut seen_paths: HashSet<PathBuf> = HashSet::new();

        for cand in extract_deliverable_paths_from_reply(reply) {
            if file_ids.len() >= 6 {
                break;
            }
            let Ok(canon) = tokio::fs::canonicalize(&cand).await else {
                continue;
            };
            if canon.starts_with(&cache_dir_canon) || !seen_paths.insert(canon.clone()) {
                continue;
            }
            let Ok(meta) = tokio::fs::metadata(&canon).await else {
                continue;
            };
            if !meta.is_file() || meta.len() == 0 || meta.len() > 100 * 1024 * 1024 {
                continue;
            }
            let Ok(bytes) = tokio::fs::read(&canon).await else {
                continue;
            };
            let sha = sha256_bytes_hex(&bytes);
            if !seen_shas.insert(sha) {
                continue;
            }
            let file_name = canon
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("export.bin");
            let mime = infer_mime_from_filename(file_name);
            match self
                .upload_group_file(group_id, bytes, file_name, mime, None)
                .await
            {
                Ok(uploaded) => {
                    tracing::info!(
                        group_id = %group_id,
                        agent_id = %agent_id,
                        file_id = %uploaded.id,
                        file_name = %uploaded.file_name,
                        size_bytes = uploaded.size_bytes,
                        "auto-uploaded agent exported deliverable to Group Space"
                    );
                    file_ids.push(uploaded.id);
                }
                Err(err) => {
                    tracing::warn!(
                        group_id = %group_id,
                        agent_id = %agent_id,
                        path = %canon.display(),
                        error = %err,
                        "failed to auto-upload exported deliverable to Group Space"
                    );
                }
            }
        }

        file_ids
    }

    pub async fn materialize_group_file(
        &self,
        group_id: &str,
        file_id: &str,
    ) -> Result<(DecryptedGroupFile, PathBuf, Vec<u8>), String> {
        if is_local_group_id(group_id) {
            let row = self.local_store().get_file(group_id, file_id)?;
            let local_path = self.group_space_dir(group_id).join(&row.local_rel_path);
            let plain_bytes = tokio::fs::read(&local_path)
                .await
                .map_err(|e| format!("404: 读取本地群文件失败：{e}"))?;
            let is_image = is_image_mime(&row.mime_type, &row.file_name);
            let meta = DecryptedGroupFile {
                id: row.id,
                group_id: row.group_id,
                uploader_node_id: row.uploader_node_id,
                uploader_name: row.uploader_name,
                file_name: row.file_name,
                mime_type: row.mime_type,
                size_bytes: row.size_bytes,
                sha256: row.sha256,
                storage_backend: "local".to_owned(),
                message_seq: row.message_seq,
                created_at: row.created_at,
                is_image,
                encrypted: false,
                locked: false,
            };
            return Ok((meta, local_path, plain_bytes));
        }
        let cache_dir = self.group_space_dir(group_id);
        let meta_path = file_meta_cache_path(&cache_dir, file_id);
        if let Ok(meta_bytes) = tokio::fs::read(&meta_path).await {
            if let Ok(cached) = serde_json::from_slice::<CachedGroupFileMeta>(&meta_bytes) {
                if !cached.meta.locked {
                    let cached_file_path = cache_dir.join(&cached.local_rel_path);
                    if let Ok(plain_bytes) = tokio::fs::read(&cached_file_path).await {
                        let size_ok = cached.meta.size_bytes == 0
                            || plain_bytes.len() as u64 == cached.meta.size_bytes;
                        if size_ok {
                            return Ok((cached.meta, cached_file_path, plain_bytes));
                        }
                    }
                }
            }
        }
        let hub = self.hub().await?;
        let (meta_opt, raw_bytes) = hub
            .download_group_file(group_id, file_id)
            .await
            .map_err(|e| format!("下载群空间文件失败：{e}"))?;
        let raw_meta = meta_opt.ok_or_else(|| "Hub 响应缺少文件元信息".to_owned())?;
        let file_nonce_opt = raw_meta
            .meta
            .get("e2ee_file")
            .and_then(|v| v.get("nonce"))
            .and_then(Value::as_str)
            .map(str::to_owned);
        let decrypted_meta = self.decrypt_file_view(group_id, raw_meta);

        let plain_bytes = if let Some(nonce_b64) = file_nonce_opt {
            let key_b64 = self
                .group_key_for(group_id)
                .ok_or_else(|| "本机缺少该群端到端密钥，无法解密文件".to_owned())?;
            decrypt_group_bytes(group_id, &key_b64, &nonce_b64, &raw_bytes)?
        } else {
            raw_bytes
        };

        let local_path = self
            .cache_decrypted_group_file(group_id, &decrypted_meta, &plain_bytes)
            .await?;

        Ok((decrypted_meta, local_path, plain_bytes))
    }

    pub async fn delete_group_file(&self, group_id: &str, file_id: &str) -> Result<(), String> {
        if is_local_group_id(group_id) {
            let row = self.local_store().delete_file(group_id, file_id)?;
            let local_path = self.group_space_dir(group_id).join(&row.local_rel_path);
            let _ = tokio::fs::remove_file(&local_path).await;
            self.emit_signal("updated", group_id, None);
            return Ok(());
        }
        let hub = self.hub().await?;
        hub.delete_group_file(group_id, file_id)
            .await
            .map_err(|e| format!("删除群空间文件失败：{e}"))?;

        let cache_dir = self.group_space_dir(group_id);
        let _ = tokio::fs::remove_file(file_meta_cache_path(&cache_dir, file_id)).await;
        if let Ok(mut entries) = tokio::fs::read_dir(&cache_dir).await {
            let prefix = format!("{file_id}_");
            while let Ok(Some(entry)) = entries.next_entry().await {
                if let Some(name) = entry.file_name().to_str() {
                    if name.starts_with(&prefix) {
                        let _ = tokio::fs::remove_file(entry.path()).await;
                    }
                }
            }
        }
        self.emit_signal("updated", group_id, None);
        Ok(())
    }

}
