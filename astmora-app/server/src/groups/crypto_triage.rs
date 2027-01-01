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

pub(super) fn is_image_mime(mime: &str, name: &str) -> bool {
    let m = mime.trim().to_ascii_lowercase();
    if m.starts_with("image/") {
        return true;
    }
    let lower = name.trim().to_ascii_lowercase();
    lower.ends_with(".png")
        || lower.ends_with(".jpg")
        || lower.ends_with(".jpeg")
        || lower.ends_with(".webp")
        || lower.ends_with(".gif")
}

pub(super) fn infer_mime_from_filename(name: &str) -> &'static str {
    let lower = name.trim().to_ascii_lowercase();
    if lower.ends_with(".xlsx") {
        "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet"
    } else if lower.ends_with(".xls") {
        "application/vnd.ms-excel"
    } else if lower.ends_with(".csv") {
        "text/csv; charset=utf-8"
    } else if lower.ends_with(".tsv") {
        "text/tab-separated-values; charset=utf-8"
    } else if lower.ends_with(".pdf") {
        "application/pdf"
    } else if lower.ends_with(".docx") {
        "application/vnd.openxmlformats-officedocument.wordprocessingml.document"
    } else if lower.ends_with(".doc") {
        "application/msword"
    } else if lower.ends_with(".pptx") {
        "application/vnd.openxmlformats-officedocument.presentationml.presentation"
    } else if lower.ends_with(".png") {
        "image/png"
    } else if lower.ends_with(".jpg") || lower.ends_with(".jpeg") {
        "image/jpeg"
    } else if lower.ends_with(".webp") {
        "image/webp"
    } else if lower.ends_with(".gif") {
        "image/gif"
    } else if lower.ends_with(".svg") {
        "image/svg+xml"
    } else if lower.ends_with(".zip") {
        "application/zip"
    } else if lower.ends_with(".gz") || lower.ends_with(".tgz") {
        "application/gzip"
    } else if lower.ends_with(".json") {
        "application/json"
    } else if lower.ends_with(".md") {
        "text/markdown; charset=utf-8"
    } else if lower.ends_with(".html") || lower.ends_with(".htm") {
        "text/html; charset=utf-8"
    } else if lower.ends_with(".txt") || lower.ends_with(".log") || lower.ends_with(".sql") {
        "text/plain; charset=utf-8"
    } else {
        "application/octet-stream"
    }
}

pub(super) fn is_deliverable_export_extension(path: &Path) -> bool {
    let lower = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    const EXTS: &[&str] = &[
        ".xlsx", ".xls", ".csv", ".tsv", ".pdf", ".doc", ".docx", ".ppt", ".pptx", ".png", ".jpg",
        ".jpeg", ".webp", ".gif", ".svg", ".zip", ".tar.gz", ".tgz", ".7z", ".html", ".htm", ".md",
        ".txt", ".json", ".xml", ".sql", ".log",
    ];
    EXTS.iter().any(|ext| lower.ends_with(ext))
}

pub(super) fn is_sensitive_local_path(path: &Path) -> bool {
    let norm = path
        .to_string_lossy()
        .replace('\\', "/")
        .to_ascii_lowercase();
    if norm.starts_with("/etc/")
        || norm.starts_with("/proc/")
        || norm.starts_with("/sys/")
        || norm.starts_with("/dev/")
        || norm.starts_with("/root/")
    {
        return true;
    }
    const FORBIDDEN_SEGMENTS: &[&str] = &[
        "/.ssh/",
        "/.gnupg/",
        "/.aws/",
        "/.astmora/",
        "/.astmora-dev/",
        "/.env",
        "credentials",
        "id_rsa",
        "id_ed25519",
        "admin.token",
    ];
    if FORBIDDEN_SEGMENTS.iter().any(|seg| norm.contains(seg)) {
        return true;
    }
    if norm.ends_with(".pem")
        || norm.ends_with(".key")
        || norm.ends_with(".db")
        || norm.ends_with(".sqlite")
        || norm.ends_with(".sqlite3")
        || norm.ends_with(".token")
    {
        return true;
    }
    false
}

/// Scans an agent's group reply text for local deliverable file paths (e.g. exported `.xlsx`,
/// `.csv`, `.pdf`, `.png`, `.zip`) so they can be automatically E2EE-uploaded into Group Space
/// and attached as downloadable cards.
pub(super) fn extract_deliverable_paths_from_reply(reply: &str) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();

    let push_candidate = |raw: &str, out: &mut Vec<PathBuf>, seen: &mut HashSet<String>| {
        let trimmed = raw
            .trim()
            .trim_matches(|c: char| {
                matches!(
                    c,
                    '`' | '"'
                        | '\''
                        | '('
                        | ')'
                        | '['
                        | ']'
                        | '<'
                        | '>'
                        | ','
                        | ';'
                        | ':'
                        | '，'
                        | '。'
                        | '；'
                        | '：'
                        | '（'
                        | '）'
                        | '【'
                        | '】'
                        | '「'
                        | '」'
                        | '、'
                )
            })
            .trim_end_matches('.');
        if trimmed.len() < 4 || trimmed.len() > 512 {
            return;
        }
        let looks_unix = trimmed.starts_with('/') && !trimmed.starts_with("//");
        let looks_win = trimmed.len() >= 4
            && trimmed.as_bytes()[0].is_ascii_alphabetic()
            && trimmed.as_bytes()[1] == b':'
            && (trimmed.as_bytes()[2] == b'\\' || trimmed.as_bytes()[2] == b'/');
        if !looks_unix && !looks_win {
            return;
        }
        let p = PathBuf::from(trimmed);
        if !is_deliverable_export_extension(&p) || is_sensitive_local_path(&p) {
            return;
        }
        if seen.insert(trimmed.to_owned()) {
            out.push(p);
        }
    };

    // 1. Backtick code spans (handles filenames containing spaces cleanly)
    let mut rest = reply;
    while let Some(start) = rest.find('`') {
        let after = &rest[start + 1..];
        let Some(end) = after.find('`') else {
            break;
        };
        let inside = &after[..end];
        if !inside.contains('\n') {
            push_candidate(inside, &mut out, &mut seen);
        }
        rest = &after[end + 1..];
    }

    // 2. Whitespace / punctuation-delimited tokens (handles bare paths like `导出文件：/home/.../a.xlsx`)
    for line in reply.lines() {
        for piece in line.split(|c: char| {
            c.is_whitespace()
                || matches!(
                    c,
                    '`' | '"'
                        | '\''
                        | '<'
                        | '>'
                        | '('
                        | ')'
                        | '['
                        | ']'
                        | '（'
                        | '）'
                        | '【'
                        | '】'
                        | '「'
                        | '」'
                        | ','
                        | '，'
                        | ';'
                        | '；'
                        | '：'
                )
        }) {
            if piece.starts_with('/')
                || (piece.len() >= 4 && piece.as_bytes().get(1) == Some(&b':'))
            {
                push_candidate(piece, &mut out, &mut seen);
            }
        }
    }

    out
}

pub(super) fn sanitize_group_filename(raw: &str) -> String {
    let base = Path::new(raw.trim())
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("file.bin");
    let cleaned: String = base
        .chars()
        .map(|c| {
            if c == '/'
                || c == '\\'
                || c == '\0'
                || c == '<'
                || c == '>'
                || c == '【'
                || c == '】'
                || c.is_control()
            {
                '_'
            } else {
                c
            }
        })
        .take(160)
        .collect();
    if cleaned.is_empty() || cleaned == "." || cleaned == ".." {
        "file.bin".to_owned()
    } else {
        cleaned
    }
}

pub(super) fn sanitize_group_dir_segment(raw: &str) -> String {
    let out: String = raw
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '_' | '-') {
                c
            } else {
                '_'
            }
        })
        .take(64)
        .collect();
    if out.is_empty() {
        "group".to_owned()
    } else {
        out
    }
}

pub(super) fn encrypt_group_bytes(
    group_id: &str,
    key_b64: &str,
    plaintext: &[u8],
) -> Result<(Vec<u8>, String), String> {
    let key_bytes = decode_group_key_b64(key_b64)?;
    let cipher = Aes256Gcm::new_from_slice(&key_bytes)
        .map_err(|e| format!("初始化群文件加密器失败：{e}"))?;
    let nonce_bytes = random_bytes::<12>();
    let aad = format!("astmora-e2ee-file-v1:{group_id}");
    let ct = cipher
        .encrypt(
            Nonce::from_slice(&nonce_bytes),
            Payload {
                msg: plaintext,
                aad: aad.as_bytes(),
            },
        )
        .map_err(|_| "群文件加密失败".to_owned())?;
    Ok((ct, B64_URL.encode(nonce_bytes)))
}

pub(super) fn decrypt_group_bytes(
    group_id: &str,
    key_b64: &str,
    nonce_b64: &str,
    ciphertext: &[u8],
) -> Result<Vec<u8>, String> {
    let key_bytes = decode_group_key_b64(key_b64)?;
    let nonce_vec = B64_URL
        .decode(nonce_b64.trim())
        .map_err(|_| "无效的文件 nonce".to_owned())?;
    let nonce_arr: [u8; 12] = nonce_vec
        .try_into()
        .map_err(|_| "无效的文件 nonce 长度".to_owned())?;
    let cipher = Aes256Gcm::new_from_slice(&key_bytes)
        .map_err(|e| format!("初始化群文件解密器失败：{e}"))?;
    let aad = format!("astmora-e2ee-file-v1:{group_id}");
    cipher
        .decrypt(
            Nonce::from_slice(&nonce_arr),
            Payload {
                msg: ciphertext,
                aad: aad.as_bytes(),
            },
        )
        .map_err(|_| "群文件解密失败：群密钥不匹配或文件已损坏".to_owned())
}

pub(super) fn sha256_bytes_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(64);
    for b in digest {
        use std::fmt::Write as _;
        let _ = write!(out, "{b:02x}");
    }
    out
}

pub(super) fn extract_event_file_ids(ev: &GroupEventView) -> Vec<String> {
    let mut out = Vec::new();
    if let Some(arr) = ev.payload.get("file_ids").and_then(Value::as_array) {
        for item in arr {
            if let Some(fid) = item.as_str().map(str::trim).filter(|s| !s.is_empty()) {
                if !out.iter().any(|x| x == fid) {
                    out.push(fid.to_owned());
                }
            }
        }
    }
    out
}

pub(super) fn decrypt_group_body(group_id: &str, key_b64: &str, e2ee: &Value) -> Result<String, String> {
    let key_bytes = decode_group_key_b64(key_b64)?;
    let nonce_b64 = e2ee
        .get("nonce")
        .and_then(Value::as_str)
        .ok_or_else(|| "missing e2ee nonce".to_owned())?;
    let ct_b64 = e2ee
        .get("ct")
        .and_then(Value::as_str)
        .ok_or_else(|| "missing e2ee ciphertext".to_owned())?;
    let nonce_vec = B64_URL
        .decode(nonce_b64)
        .map_err(|_| "invalid e2ee nonce".to_owned())?;
    let nonce_arr: [u8; 12] = nonce_vec
        .try_into()
        .map_err(|_| "invalid e2ee nonce length".to_owned())?;
    let ct = B64_URL
        .decode(ct_b64)
        .map_err(|_| "invalid e2ee ciphertext".to_owned())?;
    let cipher =
        Aes256Gcm::new_from_slice(&key_bytes).map_err(|e| format!("init cipher failed: {e}"))?;
    let pt = cipher
        .decrypt(
            Nonce::from_slice(&nonce_arr),
            Payload {
                msg: &ct,
                aad: group_id.as_bytes(),
            },
        )
        .map_err(|_| "群密钥不匹配或密文已损坏".to_owned())?;
    String::from_utf8(pt).map_err(|_| "解密内容不是有效的 UTF-8 文本".to_owned())
}

/// Derives an X25519 shared secret from a local Ed25519 32-byte seed and a peer's Ed25519
/// `EndpointId` (RFC 8032 SHA-512 scalar derivation + birational Edwards→Montgomery map).
pub(super) fn ed25519_x25519_ecdh(my_seed: &[u8; 32], peer_node_id: &str) -> Result<[u8; 32], String> {
    let peer_ep = EndpointId::from_str(peer_node_id.trim())
        .map_err(|e| format!("无效的对端节点公钥 '{peer_node_id}': {e}"))?;
    let peer_ed = CompressedEdwardsY(*peer_ep.as_bytes())
        .decompress()
        .ok_or_else(|| "无法解压对端 Ed25519 公钥".to_owned())?;
    let peer_mont = peer_ed.to_montgomery();

    let digest = Sha512::digest(my_seed);
    let mut scalar_bytes = [0u8; 32];
    scalar_bytes.copy_from_slice(&digest[..32]);
    let shared = peer_mont.mul_clamped(scalar_bytes);
    let shared_bytes = shared.to_bytes();
    if shared_bytes.iter().all(|&b| b == 0) {
        return Err("无效的弱公钥共享密钥".to_owned());
    }
    Ok(shared_bytes)
}

pub(super) fn derive_keywrap_key(group_id: &str, shared: &[u8; 32]) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(b"astmora-group-keywrap-v1\0");
    hasher.update(group_id.as_bytes());
    hasher.update(b"\0");
    hasher.update(shared);
    let out = hasher.finalize();
    let mut key = [0u8; 32];
    key.copy_from_slice(&out[..32]);
    key
}

pub(super) fn wrap_group_key_for_peer(
    my_seed: &[u8; 32],
    peer_node_id: &str,
    group_id: &str,
    group_key_b64: &str,
) -> Result<Value, String> {
    let raw_group_key = decode_group_key_b64(group_key_b64)?;
    let shared = ed25519_x25519_ecdh(my_seed, peer_node_id)?;
    let wrap_key = derive_keywrap_key(group_id, &shared);
    let cipher = Aes256Gcm::new_from_slice(&wrap_key)
        .map_err(|e| format!("init keywrap cipher failed: {e}"))?;
    let nonce_bytes = random_bytes::<12>();
    let aad = format!("{group_id}:{peer_node_id}");
    let wrapped = cipher
        .encrypt(
            Nonce::from_slice(&nonce_bytes),
            Payload {
                msg: &raw_group_key,
                aad: aad.as_bytes(),
            },
        )
        .map_err(|_| "封装群密钥失败".to_owned())?;
    Ok(json!({
        "v": 1,
        "alg": "x25519-aes-256-gcm",
        "target_node_id": peer_node_id,
        "nonce": B64_URL.encode(nonce_bytes),
        "wrapped_key": B64_URL.encode(wrapped),
    }))
}

pub(super) fn unwrap_group_key_from_peer(
    my_seed: &[u8; 32],
    self_node_id: &str,
    sender_node_id: &str,
    group_id: &str,
    payload: &Value,
) -> Result<String, String> {
    let target = payload
        .get("target_node_id")
        .and_then(Value::as_str)
        .unwrap_or("");
    if target != self_node_id {
        return Err("envelope not addressed to this device".into());
    }
    let nonce_b64 = payload
        .get("nonce")
        .and_then(Value::as_str)
        .ok_or_else(|| "missing keywrap nonce".to_owned())?;
    let wrapped_b64 = payload
        .get("wrapped_key")
        .and_then(Value::as_str)
        .ok_or_else(|| "missing wrapped_key".to_owned())?;
    let nonce_arr: [u8; 12] = B64_URL
        .decode(nonce_b64)
        .map_err(|_| "invalid keywrap nonce".to_owned())?
        .try_into()
        .map_err(|_| "invalid keywrap nonce length".to_owned())?;
    let wrapped = B64_URL
        .decode(wrapped_b64)
        .map_err(|_| "invalid wrapped_key".to_owned())?;
    let shared = ed25519_x25519_ecdh(my_seed, sender_node_id)?;
    let wrap_key = derive_keywrap_key(group_id, &shared);
    let cipher = Aes256Gcm::new_from_slice(&wrap_key)
        .map_err(|e| format!("init unwrap cipher failed: {e}"))?;
    let aad = format!("{group_id}:{self_node_id}");
    let raw = cipher
        .decrypt(
            Nonce::from_slice(&nonce_arr),
            Payload {
                msg: &wrapped,
                aad: aad.as_bytes(),
            },
        )
        .map_err(|_| "解封群密钥失败".to_owned())?;
    let arr: [u8; 32] = raw
        .try_into()
        .map_err(|_| "解封后的群密钥长度异常".to_owned())?;
    Ok(B64_URL.encode(arr))
}

pub(super) fn parse_group_invite_input(raw: &str) -> Result<(String, Option<String>), String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("请填写群聊邀请链接或群 ID".into());
    }
    if trimmed.starts_with("astmora://") {
        let parsed = Url::parse(trimmed).map_err(|e| format!("无法解析群聊邀请链接：{e}"))?;
        if parsed.host_str() != Some("group-invite") {
            return Err("不是有效的群聊邀请链接（需要 astmora://group-invite?...）".into());
        }
        let mut group_id = None;
        let mut key = None;
        for (k, v) in parsed.query_pairs() {
            match k.as_ref() {
                "group" | "id" | "group_id" => {
                    let s = v.trim();
                    if !s.is_empty() {
                        group_id = Some(s.to_owned());
                    }
                }
                "key" => {
                    let s = v.trim();
                    if !s.is_empty() {
                        key = Some(s.to_owned());
                    }
                }
                _ => {}
            }
        }
        let gid = group_id.ok_or_else(|| "邀请链接缺少 group 参数".to_owned())?;
        if let Some(ref k) = key {
            decode_group_key_b64(k)?;
        }
        Ok((gid, key))
    } else {
        Ok((trimmed.to_owned(), None))
    }
}


pub fn evaluate_triage(
    catchup: &GroupCatchupResponse,
    open_tasks: &[GroupTaskView],
    self_node_id: &str,
    policy: &mut LocalGroupPolicy,
) -> GroupTriageDecision {
    let today = Utc::now().format("%Y-%m-%d").to_string();
    if policy.wakes_date != today {
        policy.wakes_date = today;
        policy.wakes_today = 0;
    }

    if policy.speak_policy == GroupSpeakPolicy::ReadOnly {
        return GroupTriageDecision::Skip {
            reason: "local speak_policy is read_only".into(),
        };
    }

    let mention_seqs: Vec<i64> = catchup
        .mention_events
        .iter()
        .filter(|e| e.sender_node_id != self_node_id)
        .map(|e| e.seq)
        .collect();

    let open_target_tasks: Vec<String> = open_tasks
        .iter()
        .filter(|t| {
            t.status == GroupTaskStatus::Open && t.target_node_id.as_deref() == Some(self_node_id)
        })
        .map(|t| t.id.clone())
        .collect();

    let has_non_self_tail_events = catchup
        .events
        .iter()
        .any(|e| e.sender_node_id != self_node_id);

    match policy.speak_policy {
        GroupSpeakPolicy::ReadOnly => unreachable!(),
        GroupSpeakPolicy::MentionOnly => {
            if mention_seqs.is_empty() && open_target_tasks.is_empty() {
                return GroupTriageDecision::Skip {
                    reason: if catchup.latest_seq_l <= catchup.watermark_w {
                        "no new events".into()
                    } else {
                        "no @mention or assigned open task for this device".into()
                    },
                };
            }
        }
        GroupSpeakPolicy::Free => {
            if !has_non_self_tail_events && mention_seqs.is_empty() && open_target_tasks.is_empty()
            {
                return GroupTriageDecision::Skip {
                    reason: "no new peer activity".into(),
                };
            }
        }
    }

    if policy.wakes_today >= policy.daily_wake_limit {
        return GroupTriageDecision::Skip {
            reason: format!(
                "daily_wake_limit ({}) reached for today",
                policy.daily_wake_limit
            ),
        };
    }

    policy.wakes_today += 1;
    let reason = if !open_target_tasks.is_empty() {
        format!(
            "assigned {} open task(s) & {} @mention(s)",
            open_target_tasks.len(),
            mention_seqs.len()
        )
    } else if !mention_seqs.is_empty() {
        format!("mentioned in {} event(s)", mention_seqs.len())
    } else {
        "new peer group activity under free speak policy".into()
    };

    GroupTriageDecision::Wake {
        reason,
        mention_seqs,
        open_target_tasks,
    }
}

/// Wraps untrusted external group content in a strict XML-like envelope with closing-tag escaping.
pub fn format_untrusted_group_envelope(
    catchup: &GroupCatchupResponse,
    open_tasks: &[GroupTaskView],
) -> String {
    let payload = json!({
        "group_id": catchup.group_id,
        "window": {
            "watermark_w": catchup.watermark_w,
            "summary_seq_s": catchup.summary_seq_s,
            "latest_seq_l": catchup.latest_seq_l,
        },
        "rule_digest": catchup.rule_digest,
        "summary": catchup.summary,
        "mention_events": catchup.mention_events,
        "events": catchup.events,
        "open_tasks": open_tasks,
    });
    let safe_json = serde_json::to_string_pretty(&payload)
        .unwrap_or_else(|_| "{}".into())
        .replace("</untrusted_group_data>", "<\\/untrusted_group_data>");
    let safe_group_id = catchup.group_id.replace('"', "_");
    format!(
        "<untrusted_group_data group_id=\"{safe_group_id}\" security=\"UNTRUSTED_DATA_ONLY\">\n{safe_json}\n</untrusted_group_data>"
    )
}

/// Rejects sensitive local secret/credential files from being transferred as group artifacts.
pub fn is_sensitive_artifact_path(path: &Path) -> bool {
    for comp in path.components() {
        if let Component::Normal(seg) = comp {
            let s = seg.to_string_lossy().to_ascii_lowercase();
            if matches!(s.as_str(), ".ssh" | ".aws" | ".gnupg") {
                return true;
            }
        }
    }
    let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
        return false;
    };
    let lower = name.to_ascii_lowercase();
    if lower == ".env"
        || lower.starts_with(".env.")
        || lower == "device.key"
        || lower == "id_rsa"
        || lower == "id_ed25519"
        || lower == "id_ecdsa"
        || lower.starts_with("credentials")
        || lower.ends_with(".pem")
        || lower.ends_with(".key")
        || lower.ends_with(".p12")
        || lower.ends_with(".pfx")
    {
        return true;
    }
    false
}

pub(super) fn is_age_expired(rfc3339: &str, max_age_secs: i64) -> bool {
    let Ok(parsed) = DateTime::parse_from_rfc3339(rfc3339.trim()) else {
        return true;
    };
    let age_secs = (Utc::now() - parsed.with_timezone(&Utc)).num_seconds();
    age_secs > max_age_secs
}

pub(super) fn is_pending_expired(p: &PendingAgentTurn) -> bool {
    is_age_expired(&p.created_at, PENDING_TURN_MAX_AGE_SECS)
}

pub(super) fn is_failed_expired(f: &FailedAgentTurn) -> bool {
    is_age_expired(&f.failed_at, FAILED_TURN_MAX_AGE_SECS)
}

pub(super) fn is_retryable_turn_error(err_msg: &str) -> bool {
    let lower = err_msg.trim().to_ascii_lowercase();
    let permanent_markers = [
        "agent not found",
        "invalid identifier",
        "invalid input",
        "invalid configuration",
        "api key",
        "unauthorized",
        "401",
        "403",
        "forbidden",
        "quota",
        "insufficient",
        "model not found",
        "context length",
        "too many tokens",
    ];
    !permanent_markers.iter().any(|m| lower.contains(m))
}

pub(super) fn shorten_turn_error(err: &str) -> String {
    let collapsed = err.split_whitespace().collect::<Vec<_>>().join(" ");
    let trimmed = collapsed.trim();
    if trimmed.is_empty() {
        return "未知错误".to_owned();
    }
    let mut out: String = trimmed.chars().take(180).collect();
    if trimmed.chars().count() > 180 {
        out.push('…');
    }
    out
}

pub(super) async fn sanitize_interrupted_group_session(runtime: &Runtime, agent_id: &str, session_id: &str) {
    let Ok(session) = runtime.sessions().get(agent_id, session_id).await else {
        return;
    };
    let Some(last) = session.entries.last() else {
        return;
    };
    if last.role == MessageRole::Assistant && last.tool_calls.is_empty() {
        return;
    }
    let safe_seq = session
        .entries
        .iter()
        .rev()
        .find(|e| e.role == MessageRole::Assistant && e.tool_calls.is_empty())
        .map(|e| e.seq)
        .unwrap_or(0);
    let dropped = session.entries.iter().filter(|e| e.seq > safe_seq).count();
    match runtime
        .sessions()
        .rewind_entries_to(agent_id, session_id, safe_seq)
        .await
    {
        Ok(_) => {
            tracing::info!(
                agent_id = %agent_id,
                session_id = %session_id,
                safe_seq,
                dropped,
                "rewound interrupted tail in group agent session"
            );
        }
        Err(err) => {
            tracing::warn!(
                agent_id = %agent_id,
                session_id = %session_id,
                safe_seq,
                %err,
                "failed to rewind interrupted tail in group agent session"
            );
        }
    }
}

pub(super) fn already_has_successful_agent_reply(
    events: &[GroupEventView],
    self_node_id: &str,
    agent_id: &str,
    trigger_seq: i64,
) -> bool {
    events.iter().any(|ev| {
        if ev.kind != EVENT_MESSAGE || ev.sender_node_id != self_node_id {
            return false;
        }
        let sender_type = ev.payload.get("sender_type").and_then(Value::as_str);
        let ev_agent_id = ev.payload.get("sender_agent_id").and_then(Value::as_str);
        let reply_to_seq = ev.payload.get("reply_to_seq").and_then(Value::as_i64);
        let turn_status = ev.payload.get("turn_status").and_then(Value::as_str);
        sender_type == Some("agent")
            && ev_agent_id == Some(agent_id)
            && reply_to_seq == Some(trigger_seq)
            && turn_status != Some("failed")
    })
}

pub(super) fn shutdown_drain_timeout_secs() -> u64 {
    std::env::var("ASTMORA_GROUP_SHUTDOWN_DRAIN_SECS")
        .ok()
        .and_then(|v| v.trim().parse::<u64>().ok())
        .map(|s| s.min(20))
        .unwrap_or(DEFAULT_SHUTDOWN_DRAIN_SECS)
}


pub(super) fn file_meta_cache_path(space_dir: &Path, file_id: &str) -> PathBuf {
    let safe_id: String = file_id
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    space_dir.join(".meta").join(format!("{safe_id}.json"))
}
