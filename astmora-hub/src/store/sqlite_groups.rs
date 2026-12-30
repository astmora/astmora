use std::collections::HashSet;

use astmora_mesh::proto::{
    AddGroupAgentRequest, ArtifactRef, CreateGroupRequest, CreateGroupTaskRequest, GroupAgentView,
    GroupCatchupResponse, GroupEventView, GroupFileView, GroupKind, GroupMemberRole,
    GroupMemberView, GroupMention, GroupSpeakPolicy, GroupSummaryView, GroupTaskStatus,
    GroupTaskView, GroupView, GroupVisibility, JoinRequestStatus, JoinRequestView,
    PostGroupEventRequest, PostGroupSummaryRequest, ReviewGroupTaskRequest, ReviewJoinRequestBody,
    SubmitGroupTaskResultRequest, UpdateGroupAgentRequest, UpdateGroupMemberBody,
    UpdateGroupRequest, EVENT_MEMBER_JOINED,
    EVENT_MEMBER_REMOVED,
    EVENT_RESULT_SUBMIT, EVENT_SUMMARY_CHECKPOINT, EVENT_TASK_ACCEPT, EVENT_TASK_CLAIM,
    EVENT_TASK_CREATE, EVENT_TASK_RECLAIM, EVENT_TASK_REJECT,
};
use chrono::{DateTime, Duration, Utc};
use rusqlite::{params, Connection, OptionalExtension, Transaction};
use serde_json::{json, Value};
use uuid::Uuid;

use super::{
    sqlite::{map_sqlite_err, parse_dt, read_device_row, SqliteHubStore},
    DeviceRecord, NodeWithStatus, StoreError,
};

pub(super) const GROUPS_SCHEMA_SQL: &str = r#"
CREATE TABLE IF NOT EXISTS groups (
    id                  TEXT PRIMARY KEY,
    name                TEXT NOT NULL,
    description         TEXT NOT NULL DEFAULT '',
    visibility          TEXT NOT NULL DEFAULT 'invite_only',
    require_approval    INTEGER NOT NULL DEFAULT 1,
    is_default          INTEGER NOT NULL DEFAULT 0,
    is_account_mesh_all INTEGER NOT NULL DEFAULT 0,
    owner_node_id       TEXT NOT NULL REFERENCES devices(node_id),
    owner_account_id    TEXT NOT NULL REFERENCES accounts(id),
    latest_seq          INTEGER NOT NULL DEFAULT 0,
    last_summary_seq    INTEGER NOT NULL DEFAULT 0,
    created_at          TEXT NOT NULL,
    updated_at          TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS group_default_opt_outs (
    group_id     TEXT NOT NULL REFERENCES groups(id) ON DELETE CASCADE,
    node_id      TEXT NOT NULL REFERENCES devices(node_id) ON DELETE CASCADE,
    opted_out_at TEXT NOT NULL,
    PRIMARY KEY (group_id, node_id)
);

CREATE TABLE IF NOT EXISTS group_members (
    group_id     TEXT NOT NULL REFERENCES groups(id) ON DELETE CASCADE,
    node_id      TEXT NOT NULL REFERENCES devices(node_id) ON DELETE CASCADE,
    role         TEXT NOT NULL DEFAULT 'member',
    speak_policy TEXT NOT NULL DEFAULT 'mention_only',
    joined_at    TEXT NOT NULL,
    PRIMARY KEY (group_id, node_id)
);
CREATE INDEX IF NOT EXISTS idx_group_members_node ON group_members(node_id);

CREATE TABLE IF NOT EXISTS group_agents (
    group_id         TEXT NOT NULL REFERENCES groups(id) ON DELETE CASCADE,
    node_id          TEXT NOT NULL REFERENCES devices(node_id) ON DELETE CASCADE,
    agent_id         TEXT NOT NULL,
    agent_name       TEXT NOT NULL,
    nickname         TEXT NOT NULL DEFAULT '',
    role             TEXT NOT NULL DEFAULT '',
    added_by_node_id TEXT NOT NULL,
    created_at       TEXT NOT NULL,
    PRIMARY KEY (group_id, node_id, agent_id)
);
CREATE INDEX IF NOT EXISTS idx_group_agents_group ON group_agents(group_id);

CREATE TABLE IF NOT EXISTS group_files (
    id               TEXT PRIMARY KEY,
    group_id         TEXT NOT NULL REFERENCES groups(id) ON DELETE CASCADE,
    uploader_node_id TEXT NOT NULL,
    uploader_name    TEXT NOT NULL DEFAULT '',
    file_name        TEXT NOT NULL DEFAULT '',
    mime_type        TEXT NOT NULL DEFAULT 'application/octet-stream',
    size_bytes       INTEGER NOT NULL DEFAULT 0,
    sha256           TEXT NOT NULL,
    meta_json        TEXT NOT NULL DEFAULT '{}',
    storage_backend  TEXT NOT NULL DEFAULT 'local',
    storage_key      TEXT NOT NULL,
    message_seq      INTEGER,
    created_at       TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_group_files_group_created
    ON group_files(group_id, created_at DESC);

CREATE TABLE IF NOT EXISTS group_join_requests (
    id                  TEXT PRIMARY KEY,
    group_id            TEXT NOT NULL REFERENCES groups(id) ON DELETE CASCADE,
    node_id             TEXT NOT NULL REFERENCES devices(node_id) ON DELETE CASCADE,
    message             TEXT NOT NULL DEFAULT '',
    status              TEXT NOT NULL DEFAULT 'pending',
    created_at          TEXT NOT NULL,
    reviewed_by_node_id TEXT,
    reviewed_at         TEXT
);
CREATE INDEX IF NOT EXISTS idx_group_join_requests_group_status
    ON group_join_requests(group_id, status);

CREATE TABLE IF NOT EXISTS group_events (
    group_id       TEXT NOT NULL REFERENCES groups(id) ON DELETE CASCADE,
    seq            INTEGER NOT NULL,
    kind           TEXT NOT NULL,
    sender_node_id TEXT NOT NULL,
    sender_name    TEXT NOT NULL DEFAULT '',
    task_id        TEXT,
    body           TEXT NOT NULL DEFAULT '',
    payload_json   TEXT NOT NULL DEFAULT '{}',
    mentions_json  TEXT NOT NULL DEFAULT '[]',
    artifact_json  TEXT,
    created_at     TEXT NOT NULL,
    PRIMARY KEY (group_id, seq)
);
CREATE INDEX IF NOT EXISTS idx_group_events_group_seq
    ON group_events(group_id, seq);

CREATE TABLE IF NOT EXISTS group_event_mentions (
    group_id          TEXT NOT NULL,
    seq               INTEGER NOT NULL,
    mentioned_node_id TEXT NOT NULL,
    mentioned_agent   TEXT NOT NULL DEFAULT '',
    PRIMARY KEY (group_id, seq, mentioned_node_id, mentioned_agent),
    FOREIGN KEY (group_id, seq) REFERENCES group_events(group_id, seq) ON DELETE CASCADE
);
CREATE INDEX IF NOT EXISTS idx_group_event_mentions_node
    ON group_event_mentions(mentioned_node_id, group_id, seq);

CREATE TABLE IF NOT EXISTS group_tasks (
    id                  TEXT PRIMARY KEY,
    group_id            TEXT NOT NULL REFERENCES groups(id) ON DELETE CASCADE,
    title               TEXT NOT NULL,
    description         TEXT NOT NULL DEFAULT '',
    required_capability TEXT,
    creator_node_id     TEXT NOT NULL,
    target_node_id      TEXT,
    assignee_node_id    TEXT,
    status              TEXT NOT NULL DEFAULT 'open',
    claim_ttl_secs      INTEGER NOT NULL DEFAULT 300,
    claim_expires_at    TEXT,
    result_summary      TEXT,
    result_output_json  TEXT NOT NULL DEFAULT 'null',
    artifact_json       TEXT,
    created_at          TEXT NOT NULL,
    updated_at          TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_group_tasks_group_status
    ON group_tasks(group_id, status);

CREATE TABLE IF NOT EXISTS group_summaries (
    group_id       TEXT NOT NULL REFERENCES groups(id) ON DELETE CASCADE,
    from_seq       INTEGER NOT NULL,
    to_seq         INTEGER NOT NULL,
    summary_text   TEXT NOT NULL,
    author_node_id TEXT NOT NULL,
    created_at     TEXT NOT NULL,
    PRIMARY KEY (group_id, to_seq)
);
"#;

const MAX_EVENT_BODY_BYTES: usize = 32 * 1024;
const MAX_INLINE_ARTIFACT_BYTES: usize = 16 * 1024;
const MAX_CLIENT_EVENT_MENTIONS: usize = 32;
const ALLOWED_CLIENT_EVENT_KINDS: &[&str] = &[
    "message",
    "artifact.push",
    "approval.request",
    "approval.decision",
    "system",
    "e2ee.key",
    "voice.call.signal",
    "voice.call.record",
];

fn speak_policy_rank(policy: GroupSpeakPolicy) -> u8 {
    match policy {
        GroupSpeakPolicy::ReadOnly => 0,
        GroupSpeakPolicy::MentionOnly => 1,
        GroupSpeakPolicy::Free => 2,
    }
}

fn visibility_str(v: GroupVisibility) -> &'static str {
    match v {
        GroupVisibility::Public => "public",
        GroupVisibility::InviteOnly => "invite_only",
    }
}

fn parse_visibility(s: &str) -> GroupVisibility {
    match s {
        "public" => GroupVisibility::Public,
        _ => GroupVisibility::InviteOnly,
    }
}

fn role_str(r: GroupMemberRole) -> &'static str {
    match r {
        GroupMemberRole::Owner => "owner",
        GroupMemberRole::Admin => "admin",
        GroupMemberRole::Member => "member",
    }
}

fn parse_role(s: &str) -> GroupMemberRole {
    match s {
        "owner" => GroupMemberRole::Owner,
        "admin" => GroupMemberRole::Admin,
        _ => GroupMemberRole::Member,
    }
}

fn speak_policy_str(p: GroupSpeakPolicy) -> &'static str {
    match p {
        GroupSpeakPolicy::Free => "free",
        GroupSpeakPolicy::MentionOnly => "mention_only",
        GroupSpeakPolicy::ReadOnly => "read_only",
    }
}

fn parse_speak_policy(s: &str) -> GroupSpeakPolicy {
    match s {
        "free" => GroupSpeakPolicy::Free,
        "read_only" => GroupSpeakPolicy::ReadOnly,
        _ => GroupSpeakPolicy::MentionOnly,
    }
}

fn join_status_str(s: JoinRequestStatus) -> &'static str {
    match s {
        JoinRequestStatus::Pending => "pending",
        JoinRequestStatus::Approved => "approved",
        JoinRequestStatus::Rejected => "rejected",
    }
}

fn parse_join_status(s: &str) -> JoinRequestStatus {
    match s {
        "approved" => JoinRequestStatus::Approved,
        "rejected" => JoinRequestStatus::Rejected,
        _ => JoinRequestStatus::Pending,
    }
}

fn task_status_str(s: GroupTaskStatus) -> &'static str {
    match s {
        GroupTaskStatus::Open => "open",
        GroupTaskStatus::Claimed => "claimed",
        GroupTaskStatus::Submitted => "submitted",
        GroupTaskStatus::Accepted => "accepted",
        GroupTaskStatus::Rejected => "rejected",
        GroupTaskStatus::Expired => "expired",
        GroupTaskStatus::Cancelled => "cancelled",
    }
}

fn parse_task_status(s: &str) -> GroupTaskStatus {
    match s {
        "claimed" => GroupTaskStatus::Claimed,
        "submitted" => GroupTaskStatus::Submitted,
        "accepted" => GroupTaskStatus::Accepted,
        "rejected" => GroupTaskStatus::Rejected,
        "expired" => GroupTaskStatus::Expired,
        "cancelled" => GroupTaskStatus::Cancelled,
        _ => GroupTaskStatus::Open,
    }
}

fn read_group_row(r: &rusqlite::Row<'_>) -> Result<GroupView, rusqlite::Error> {
    let vis_s: String = r.get(3)?;
    let req_app: i64 = r.get(4)?;
    let is_def: i64 = r.get(12)?;
    let is_mesh_all: i64 = r.get(13)?;
    Ok(GroupView {
        id: r.get(0)?,
        name: r.get(1)?,
        description: r.get(2)?,
        group_kind: GroupKind::MeshE2ee,
        state_machine_kind: None,
        target_agent_id: None,
        visibility: parse_visibility(&vis_s),
        require_approval: req_app != 0,
        is_default: is_def != 0,
        is_account_mesh_all: is_mesh_all != 0,
        owner_node_id: r.get(5)?,
        owner_account_id: r.get(6)?,
        latest_seq: r.get(7)?,
        last_summary_seq: r.get(8)?,
        created_at: r.get(9)?,
        updated_at: r.get(10)?,
        member_count: r.get::<_, i64>(11)?.max(0) as u64,
    })
}

fn fetch_group_sync(conn: &Connection, group_id: &str) -> Result<Option<GroupView>, StoreError> {
    conn.query_row(
        "SELECT g.id, g.name, g.description, g.visibility, g.require_approval,
                g.owner_node_id, g.owner_account_id, g.latest_seq, g.last_summary_seq,
                g.created_at, g.updated_at,
                (SELECT COUNT(*)
                 FROM group_members gm
                 JOIN devices d ON d.node_id = gm.node_id
                 WHERE gm.group_id = g.id AND d.revoked_at IS NULL) AS member_count,
                g.is_default,
                g.is_account_mesh_all
         FROM groups g
         WHERE g.id = ?1",
        params![group_id],
        read_group_row,
    )
    .optional()
    .map_err(map_sqlite_err)
}

/// Ensures the account owning `node_id` has its built-in private E2EE 「组网全员协作群」
/// (`is_account_mesh_all = 1`) and auto-enrolls all active devices under that account.
/// Returns `Some((group_id, newly_enrolled_any))` when provisioned.
pub(super) fn ensure_account_mesh_all_group_sync(
    conn: &Connection,
    node_id: &str,
    now_str: &str,
) -> Result<Option<(String, bool)>, StoreError> {
    let account_id: Option<String> = conn
        .query_row(
            "SELECT account_id FROM devices WHERE node_id = ?1 AND revoked_at IS NULL",
            params![node_id],
            |r| r.get(0),
        )
        .optional()
        .map_err(map_sqlite_err)?;
    let Some(account_id) = account_id else {
        return Ok(None);
    };

    let existing: Option<(String, String)> = conn
        .query_row(
            "SELECT id, owner_node_id FROM groups
             WHERE owner_account_id = ?1 AND is_account_mesh_all = 1
             ORDER BY created_at ASC LIMIT 1",
            params![account_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()
        .map_err(map_sqlite_err)?;

    let (group_id, owner_node_id) = if let Some((id, owner)) = existing {
        (id, owner)
    } else {
        let id = format!("grp_mesh_{}", &Uuid::new_v4().simple().to_string()[..12]);
        conn.execute(
            "INSERT INTO groups
                (id, name, description, visibility, require_approval, is_default, is_account_mesh_all,
                 owner_node_id, owner_account_id, latest_seq, last_summary_seq, created_at, updated_at)
             VALUES (?1, ?2, ?3, 'invite_only', 1, 0, 1, ?4, ?5, 0, 0, ?6, ?6)",
            params![
                id,
                "组网全员协作群",
                "同账号 Astmora Mesh 组网自动同步群：名下所有设备自动入群并同步全员智能体，端到端加密，多端消息一致。",
                node_id,
                account_id,
                now_str,
            ],
        )
        .map_err(map_sqlite_err)?;
        (id, node_id.to_owned())
    };

    let inserted = conn
        .execute(
            "INSERT OR IGNORE INTO group_members (group_id, node_id, role, speak_policy, joined_at)
             SELECT ?1, d.node_id,
                    CASE WHEN d.node_id = ?2 THEN 'owner' ELSE 'admin' END,
                    'mention_only',
                    ?3
             FROM devices d
             WHERE d.account_id = ?4 AND d.revoked_at IS NULL",
            params![group_id, owner_node_id, now_str, account_id],
        )
        .map_err(map_sqlite_err)?;

    replace_stale_same_machine_members_tx(conn, &group_id, node_id, now_str)?;

    Ok(Some((group_id, inserted > 0)))
}

/// Keeps strictly one `is_account_mesh_all = 1` group per account when an anonymous `device_key`
/// account is claimed or merged into `target_account_id`.
pub(super) fn merge_account_mesh_all_group_on_account_merge_sync(
    conn: &Connection,
    old_account_id: &str,
    target_account_id: &str,
    now_str: &str,
) -> Result<(), StoreError> {
    if old_account_id == target_account_id {
        return Ok(());
    }
    let old_gid: Option<String> = conn
        .query_row(
            "SELECT id FROM groups
             WHERE owner_account_id = ?1 AND is_account_mesh_all = 1
             ORDER BY created_at ASC LIMIT 1",
            params![old_account_id],
            |r| r.get(0),
        )
        .optional()
        .map_err(map_sqlite_err)?;
    let Some(old_gid) = old_gid else {
        return Ok(());
    };
    let target_has_one: bool = conn
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM groups WHERE owner_account_id = ?1 AND is_account_mesh_all = 1)",
            params![target_account_id],
            |r| r.get(0),
        )
        .map_err(map_sqlite_err)?;
    if !target_has_one {
        conn.execute(
            "UPDATE groups SET owner_account_id = ?2, updated_at = ?3 WHERE id = ?1",
            params![old_gid, target_account_id, now_str],
        )
        .map_err(map_sqlite_err)?;
    } else {
        let old_has_remaining_devices: bool = conn
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM devices WHERE account_id = ?1 AND revoked_at IS NULL)",
                params![old_account_id],
                |r| r.get(0),
            )
            .map_err(map_sqlite_err)?;
        if !old_has_remaining_devices {
            for sql in [
                "DELETE FROM group_default_opt_outs WHERE group_id = ?1",
                "DELETE FROM group_event_mentions WHERE group_id = ?1",
                "DELETE FROM group_events WHERE group_id = ?1",
                "DELETE FROM group_summaries WHERE group_id = ?1",
                "DELETE FROM group_tasks WHERE group_id = ?1",
                "DELETE FROM group_join_requests WHERE group_id = ?1",
                "DELETE FROM group_files WHERE group_id = ?1",
                "DELETE FROM group_agents WHERE group_id = ?1",
                "DELETE FROM group_members WHERE group_id = ?1",
                "DELETE FROM groups WHERE id = ?1",
            ] {
                conn.execute(sql, params![old_gid])
                    .map_err(map_sqlite_err)?;
            }
        }
    }
    Ok(())
}

/// Silently enrolls an active device into every platform-default group (`is_default = 1`,
/// `visibility = 'public'`, `require_approval = 0`) unless the device explicitly left it.
pub(super) fn ensure_default_groups_for_node_sync(
    conn: &Connection,
    node_id: &str,
    now_str: &str,
) -> Result<usize, StoreError> {
    let inserted = conn
        .execute(
            "INSERT OR IGNORE INTO group_members (group_id, node_id, role, speak_policy, joined_at)
             SELECT g.id, d.node_id, 'member', 'mention_only', ?2
             FROM groups g
             JOIN devices d ON d.node_id = ?1
             WHERE g.is_default = 1
               AND g.visibility = 'public'
               AND g.require_approval = 0
               AND d.revoked_at IS NULL
               AND NOT EXISTS (
                   SELECT 1 FROM group_default_opt_outs o
                   WHERE o.group_id = g.id AND o.node_id = d.node_id
               )",
            params![node_id, now_str],
        )
        .map_err(map_sqlite_err)?;

    let mut stmt = conn
        .prepare(
            "SELECT g.id
             FROM groups g
             JOIN group_members gm ON gm.group_id = g.id AND gm.node_id = ?1
             WHERE g.is_default = 1
               AND g.visibility = 'public'
               AND g.require_approval = 0",
        )
        .map_err(map_sqlite_err)?;
    let default_group_ids: Vec<String> = stmt
        .query_map(params![node_id], |r| r.get(0))
        .map_err(map_sqlite_err)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(map_sqlite_err)?;
    drop(stmt);

    for gid in default_group_ids {
        replace_stale_same_machine_members_tx(conn, &gid, node_id, now_str)?;
    }

    Ok(inserted)
}

fn read_member_row(r: &rusqlite::Row<'_>) -> Result<GroupMemberView, rusqlite::Error> {
    let role_s: String = r.get(4)?;
    let policy_s: String = r.get(5)?;
    let caps_s: String = r.get(6)?;
    let online_i: i64 = r.get(7)?;
    let account_handle: Option<String> = r
        .get::<_, Option<String>>(10)
        .ok()
        .flatten()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty());
    Ok(GroupMemberView {
        group_id: r.get(0)?,
        node_id: r.get(1)?,
        account_id: r.get(2)?,
        account_handle,
        device_name: r.get(3)?,
        role: parse_role(&role_s),
        speak_policy: parse_speak_policy(&policy_s),
        capabilities: serde_json::from_str(&caps_s).unwrap_or_default(),
        online: online_i != 0,
        joined_at: r.get(8)?,
        last_seen_at: r.get(9)?,
    })
}

fn fetch_member_sync(
    conn: &Connection,
    group_id: &str,
    node_id: &str,
    now_str: &str,
) -> Result<Option<GroupMemberView>, StoreError> {
    conn.query_row(
        "SELECT gm.group_id, gm.node_id, d.account_id, d.name, gm.role, gm.speak_policy,
                d.capabilities_json,
                CASE WHEN e.expires_at IS NOT NULL AND e.expires_at > ?3 THEN 1 ELSE 0 END AS is_online,
                gm.joined_at, d.last_seen_at, a.handle
         FROM group_members gm
         JOIN devices d ON d.node_id = gm.node_id
         LEFT JOIN accounts a ON a.id = d.account_id
         LEFT JOIN device_endpoints e ON e.node_id = d.node_id
         WHERE gm.group_id = ?1 AND gm.node_id = ?2 AND d.revoked_at IS NULL",
        params![group_id, node_id, now_str],
        read_member_row,
    )
    .optional()
    .map_err(map_sqlite_err)
}

fn read_event_row(r: &rusqlite::Row<'_>) -> Result<GroupEventView, rusqlite::Error> {
    let payload_s: String = r.get(7)?;
    let mentions_s: String = r.get(8)?;
    let artifact_s: Option<String> = r.get(9)?;
    Ok(GroupEventView {
        group_id: r.get(0)?,
        seq: r.get(1)?,
        kind: r.get(2)?,
        sender_node_id: r.get(3)?,
        sender_name: r.get(4)?,
        task_id: r.get(5)?,
        body: r.get(6)?,
        payload: serde_json::from_str(&payload_s).unwrap_or(Value::Null),
        mentions: serde_json::from_str(&mentions_s).unwrap_or_default(),
        artifact: artifact_s.and_then(|s| serde_json::from_str(&s).ok()),
        created_at: r.get(10)?,
    })
}

fn read_task_row(r: &rusqlite::Row<'_>) -> Result<GroupTaskView, rusqlite::Error> {
    let status_s: String = r.get(8)?;
    let output_s: String = r.get(11)?;
    let artifact_s: Option<String> = r.get(12)?;
    Ok(GroupTaskView {
        id: r.get(0)?,
        group_id: r.get(1)?,
        title: r.get(2)?,
        description: r.get(3)?,
        required_capability: r.get(4)?,
        creator_node_id: r.get(5)?,
        target_node_id: r.get(6)?,
        assignee_node_id: r.get(7)?,
        status: parse_task_status(&status_s),
        claim_expires_at: r.get(9)?,
        result_summary: r.get(10)?,
        result_output: serde_json::from_str(&output_s).unwrap_or(Value::Null),
        artifact: artifact_s.and_then(|s| serde_json::from_str(&s).ok()),
        created_at: r.get(13)?,
        updated_at: r.get(14)?,
    })
}

fn fetch_task_sync(conn: &Connection, group_id: &str, task_id: &str) -> Result<Option<GroupTaskView>, StoreError> {
    conn.query_row(
        "SELECT id, group_id, title, description, required_capability, creator_node_id,
                target_node_id, assignee_node_id, status, claim_expires_at,
                result_summary, result_output_json, artifact_json, created_at, updated_at
         FROM group_tasks
         WHERE group_id = ?1 AND id = ?2",
        params![group_id, task_id],
        read_task_row,
    )
    .optional()
    .map_err(map_sqlite_err)
}

fn append_event_tx(
    tx: &Transaction<'_>,
    group_id: &str,
    kind: &str,
    sender_node_id: &str,
    sender_name: &str,
    task_id: Option<&str>,
    body: &str,
    payload: &Value,
    mentions: &[GroupMention],
    artifact: Option<&ArtifactRef>,
    now_str: &str,
) -> Result<GroupEventView, StoreError> {
    if body.len() > MAX_EVENT_BODY_BYTES {
        return Err(StoreError::InvalidInput(format!(
            "event body exceeds {MAX_EVENT_BODY_BYTES} bytes limit"
        )));
    }
    if let Some(art) = artifact {
        if let Some(inline) = art.inline_text.as_deref() {
            if inline.len() > MAX_INLINE_ARTIFACT_BYTES {
                return Err(StoreError::InvalidInput(format!(
                    "inline artifact exceeds {MAX_INLINE_ARTIFACT_BYTES} bytes; use /astmora/xfer/1"
                )));
            }
        }
    }

    let next_seq: i64 = tx
        .query_row(
            "UPDATE groups
             SET latest_seq = latest_seq + 1, updated_at = ?2
             WHERE id = ?1
             RETURNING latest_seq",
            params![group_id, now_str],
            |r| r.get(0),
        )
        .optional()
        .map_err(map_sqlite_err)?
        .ok_or_else(|| StoreError::NotFound("group not found".into()))?;

    // Deduplicate mentions by (node_id, agent_id) so a single message can @multiple agents on one host.
    let mut dedup_mentions: Vec<GroupMention> = Vec::new();
    for m in mentions {
        let clean = m.node_id.trim();
        let clean_agent = m
            .agent_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        if clean.is_empty()
            || dedup_mentions
                .iter()
                .any(|x| x.node_id == clean && x.agent_id == clean_agent)
        {
            continue;
        }
        dedup_mentions.push(GroupMention {
            node_id: clean.to_owned(),
            agent_id: clean_agent,
        });
    }

    let payload_json = serde_json::to_string(payload).unwrap_or_else(|_| "{}".into());
    let mentions_json = serde_json::to_string(&dedup_mentions).unwrap_or_else(|_| "[]".into());
    let artifact_json = artifact.and_then(|a| serde_json::to_string(a).ok());

    tx.execute(
        "INSERT INTO group_events
            (group_id, seq, kind, sender_node_id, sender_name, task_id, body,
             payload_json, mentions_json, artifact_json, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
        params![
            group_id,
            next_seq,
            kind,
            sender_node_id,
            sender_name,
            task_id,
            body,
            payload_json,
            mentions_json,
            artifact_json,
            now_str,
        ],
    )
    .map_err(map_sqlite_err)?;

    for m in &dedup_mentions {
        tx.execute(
            "INSERT OR IGNORE INTO group_event_mentions (group_id, seq, mentioned_node_id, mentioned_agent)
             VALUES (?1, ?2, ?3, ?4)",
            params![
                group_id,
                next_seq,
                m.node_id,
                m.agent_id.as_deref().unwrap_or("")
            ],
        )
        .map_err(map_sqlite_err)?;
    }

    Ok(GroupEventView {
        group_id: group_id.to_owned(),
        seq: next_seq,
        kind: kind.to_owned(),
        sender_node_id: sender_node_id.to_owned(),
        sender_name: sender_name.to_owned(),
        task_id: task_id.map(str::to_owned),
        body: body.to_owned(),
        payload: payload.clone(),
        mentions: dedup_mentions,
        artifact: artifact.cloned(),
        created_at: now_str.to_owned(),
    })
}

fn reclaim_expired_tasks_tx(
    tx: &Transaction<'_>,
    group_id: &str,
    now: DateTime<Utc>,
) -> Result<Vec<GroupTaskView>, StoreError> {
    let now_str = now.to_rfc3339();
    let mut stmt = tx
        .prepare(
            "SELECT id, group_id, title, description, required_capability, creator_node_id,
                    target_node_id, assignee_node_id, status, claim_expires_at,
                    result_summary, result_output_json, artifact_json, created_at, updated_at
             FROM group_tasks
             WHERE group_id = ?1 AND status = 'claimed' AND claim_expires_at IS NOT NULL",
        )
        .map_err(map_sqlite_err)?;

    let candidates: Vec<GroupTaskView> = stmt
        .query_map(params![group_id], read_task_row)
        .map_err(map_sqlite_err)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(map_sqlite_err)?;
    drop(stmt);

    let mut reclaimed = Vec::new();
    for task in candidates {
        let Some(ref exp_raw) = task.claim_expires_at else {
            continue;
        };
        let Ok(exp_dt) = parse_dt(exp_raw) else {
            continue;
        };
        if exp_dt > now {
            continue;
        }

        let prev_assignee = task.assignee_node_id.clone();
        tx.execute(
            "UPDATE group_tasks
             SET status = 'open', assignee_node_id = NULL, claim_expires_at = NULL, updated_at = ?2
             WHERE id = ?1 AND status = 'claimed'",
            params![task.id, now_str],
        )
        .map_err(map_sqlite_err)?;

        let mut updated = task;
        updated.status = GroupTaskStatus::Open;
        updated.assignee_node_id = None;
        updated.claim_expires_at = None;
        updated.updated_at = now_str.clone();

        append_event_tx(
            tx,
            group_id,
            EVENT_TASK_RECLAIM,
            &updated.creator_node_id,
            "lease-reclaimer",
            Some(&updated.id),
            &format!("Task '{}' claim expired and returned to open", updated.title),
            &json!({
                "task_id": updated.id,
                "previous_assignee": prev_assignee,
            }),
            &[],
            None,
            &now_str,
        )?;
        reclaimed.push(updated);
    }

    Ok(reclaimed)
}

impl SqliteHubStore {
    pub(super) async fn shares_active_group_impl(
        &self,
        node_a: &str,
        node_b: &str,
    ) -> Result<bool, StoreError> {
        let node_a = node_a.to_owned();
        let node_b = node_b.to_owned();
        self.run(move |conn| {
            let found: Option<i64> = conn
                .query_row(
                    "SELECT 1
                     FROM group_members a
                     JOIN group_members b ON b.group_id = a.group_id
                     JOIN devices da ON da.node_id = a.node_id
                     JOIN devices db ON db.node_id = b.node_id
                     WHERE a.node_id = ?1
                       AND b.node_id = ?2
                       AND da.revoked_at IS NULL
                       AND db.revoked_at IS NULL
                     LIMIT 1",
                    params![node_a, node_b],
                    |r| r.get(0),
                )
                .optional()
                .map_err(map_sqlite_err)?;
            Ok(found.is_some())
        })
        .await
    }

    pub(super) async fn list_group_peer_nodes_impl(
        &self,
        node_id: &str,
        now: DateTime<Utc>,
    ) -> Result<Vec<NodeWithStatus>, StoreError> {
        let node_id = node_id.to_owned();
        let now_str = now.to_rfc3339();
        self.run(move |conn| {
            let mut stmt = conn
                .prepare(
                    "SELECT DISTINCT d.node_id, d.account_id, d.name, d.legacy_device_id,
                                     d.os, d.arch, d.app_version, d.capabilities_json,
                                     d.revoked_at, d.created_at, d.last_seen_at, d.machine_id,
                                     d.mesh_ip,
                                     CASE WHEN e.expires_at IS NOT NULL AND e.expires_at > ?2 THEN 1 ELSE 0 END AS is_online,
                                     d.mesh_domain
                     FROM group_members gm_self
                     JOIN group_members gm_peer ON gm_peer.group_id = gm_self.group_id
                     JOIN devices d ON d.node_id = gm_peer.node_id
                     LEFT JOIN device_endpoints e ON e.node_id = d.node_id
                     WHERE gm_self.node_id = ?1
                       AND gm_peer.node_id != ?1
                       AND d.revoked_at IS NULL
                     ORDER BY d.last_seen_at DESC",
                )
                .map_err(map_sqlite_err)?;
            let rows = stmt
                .query_map(params![node_id, now_str], |r| {
                    let dev = read_device_row(r)?;
                    let online: i64 = r.get(13)?;
                    Ok(NodeWithStatus {
                        device: dev,
                        online: online != 0,
                        direct_addrs: Vec::new(),
                        relay_url: None,
                    })
                })
                .map_err(map_sqlite_err)?;
            let mut out = Vec::new();
            for row in rows {
                out.push(row.map_err(map_sqlite_err)?);
            }
            Ok(out)
        })
        .await
    }

    pub(super) async fn list_active_group_member_ids_impl(
        &self,
        group_id: &str,
    ) -> Result<Vec<String>, StoreError> {
        let group_id = group_id.to_owned();
        self.run(move |conn| {
            let mut stmt = conn
                .prepare(
                    "SELECT gm.node_id
                     FROM group_members gm
                     JOIN devices d ON d.node_id = gm.node_id
                     WHERE gm.group_id = ?1 AND d.revoked_at IS NULL",
                )
                .map_err(map_sqlite_err)?;
            let rows = stmt
                .query_map(params![group_id], |r| r.get::<_, String>(0))
                .map_err(map_sqlite_err)?;
            let mut out = Vec::new();
            for row in rows {
                out.push(row.map_err(map_sqlite_err)?);
            }
            Ok(out)
        })
        .await
    }

    pub(super) async fn create_group_impl(
        &self,
        owner: &DeviceRecord,
        req: &CreateGroupRequest,
    ) -> Result<GroupView, StoreError> {
        let name = req.name.trim().to_owned();
        if name.is_empty() || name.chars().count() > 80 {
            return Err(StoreError::InvalidInput(
                "group name must be 1..=80 characters".into(),
            ));
        }
        let desc = req.description.trim().chars().take(500).collect::<String>();
        let vis = visibility_str(req.visibility).to_owned();
        let req_approval = if req.require_approval { 1i64 } else { 0i64 };
        let owner = owner.clone();

        self.run(move |conn| {
            let now_str = Utc::now().to_rfc3339();
            let group_id = format!("grp_{}", &Uuid::new_v4().simple().to_string()[..16]);
            let tx = conn.transaction().map_err(map_sqlite_err)?;
            tx.execute(
                "INSERT INTO groups
                    (id, name, description, visibility, require_approval, owner_node_id, owner_account_id,
                     latest_seq, last_summary_seq, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 0, 0, ?8, ?8)",
                params![
                    group_id,
                    name,
                    desc,
                    vis,
                    req_approval,
                    owner.node_id,
                    owner.account_id,
                    now_str,
                ],
            )
            .map_err(map_sqlite_err)?;

            tx.execute(
                "INSERT INTO group_members (group_id, node_id, role, speak_policy, joined_at)
                 VALUES (?1, ?2, 'owner', 'free', ?3)",
                params![group_id, owner.node_id, now_str],
            )
            .map_err(map_sqlite_err)?;

            append_event_tx(
                &tx,
                &group_id,
                EVENT_MEMBER_JOINED,
                &owner.node_id,
                &owner.name,
                None,
                &format!("Group '{}' created by {}", name, owner.name),
                &json!({ "role": "owner" }),
                &[],
                None,
                &now_str,
            )?;

            tx.commit().map_err(map_sqlite_err)?;
            fetch_group_sync(conn, &group_id)?
                .ok_or_else(|| StoreError::Storage("group missing after creation".into()))
        })
        .await
    }

    pub(super) async fn update_group_impl(
        &self,
        group_id: &str,
        actor_node_id: &str,
        req: &UpdateGroupRequest,
        now: DateTime<Utc>,
    ) -> Result<GroupView, StoreError> {
        let group_id = group_id.to_owned();
        let actor_node_id = actor_node_id.to_owned();
        let req = req.clone();
        let now_str = now.to_rfc3339();
        self.run(move |conn| {
            let actor = fetch_member_sync(conn, &group_id, &actor_node_id, &now_str)?
                .ok_or_else(|| StoreError::Forbidden("not a member of this group".into()))?;
            if !matches!(actor.role, GroupMemberRole::Owner | GroupMemberRole::Admin) {
                return Err(StoreError::Forbidden(
                    "only group owner or admin can update group settings".into(),
                ));
            }
            let current = fetch_group_sync(conn, &group_id)?
                .ok_or_else(|| StoreError::NotFound("group not found".into()))?;
            let next_name = match req.name.as_deref() {
                Some(raw) => {
                    let trimmed = raw.trim().to_owned();
                    if trimmed.is_empty() || trimmed.chars().count() > 80 {
                        return Err(StoreError::InvalidInput(
                            "group name must be 1..=80 characters".into(),
                        ));
                    }
                    trimmed
                }
                None => current.name.clone(),
            };
            let next_desc = match req.description.as_deref() {
                Some(raw) => raw.trim().chars().take(500).collect::<String>(),
                None => current.description.clone(),
            };
            let next_vis = if current.is_account_mesh_all {
                if req.visibility == Some(GroupVisibility::Public) {
                    return Err(StoreError::Forbidden(
                        "同账号组网全员群不可设为公开群".into(),
                    ));
                }
                "invite_only".to_owned()
            } else {
                visibility_str(req.visibility.unwrap_or(current.visibility)).to_owned()
            };
            let next_req_approval = if current.is_account_mesh_all {
                1i64
            } else if req.require_approval.unwrap_or(current.require_approval) {
                1i64
            } else {
                0i64
            };
            conn.execute(
                "UPDATE groups
                 SET name = ?2, description = ?3, visibility = ?4, require_approval = ?5, updated_at = ?6
                 WHERE id = ?1",
                params![group_id, next_name, next_desc, next_vis, next_req_approval, now_str],
            )
            .map_err(map_sqlite_err)?;
            fetch_group_sync(conn, &group_id)?
                .ok_or_else(|| StoreError::NotFound("group missing after update".into()))
        })
        .await
    }

    pub(super) async fn set_group_default_impl(
        &self,
        group_id: &str,
        is_default: bool,
        now: DateTime<Utc>,
    ) -> Result<GroupView, StoreError> {
        let group_id = group_id.to_owned();
        let now_str = now.to_rfc3339();
        self.run(move |conn| {
            let current = fetch_group_sync(conn, &group_id)?
                .ok_or_else(|| StoreError::NotFound("group not found".into()))?;
            if current.is_account_mesh_all {
                return Err(StoreError::Forbidden(
                    "同账号组网全员群不可标记为全平台默认群".into(),
                ));
            }
            if is_default
                && (current.visibility != GroupVisibility::Public || current.require_approval)
            {
                return Err(StoreError::InvalidInput(
                    "only public no-approval groups can be marked as default".into(),
                ));
            }
            let tx = conn.transaction().map_err(map_sqlite_err)?;
            tx.execute(
                "UPDATE groups SET is_default = ?2, updated_at = ?3 WHERE id = ?1",
                params![group_id, if is_default { 1i64 } else { 0i64 }, now_str],
            )
            .map_err(map_sqlite_err)?;
            if is_default {
                tx.execute(
                    "INSERT OR IGNORE INTO group_members (group_id, node_id, role, speak_policy, joined_at)
                     SELECT ?1, d.node_id, 'member', 'mention_only', ?2
                     FROM devices d
                     LEFT JOIN device_endpoints e ON e.node_id = d.node_id
                     WHERE d.revoked_at IS NULL
                       AND NOT EXISTS (
                           SELECT 1 FROM group_default_opt_outs o
                           WHERE o.group_id = ?1 AND o.node_id = d.node_id
                       )
                       AND (
                           TRIM(COALESCE(d.machine_id, '')) = ''
                           OR (e.expires_at IS NOT NULL AND e.expires_at > ?2)
                           OR NOT EXISTS (
                               SELECT 1
                               FROM devices d2
                               LEFT JOIN device_endpoints e2 ON e2.node_id = d2.node_id
                               WHERE d2.revoked_at IS NULL
                                 AND d2.account_id = d.account_id
                                 AND d2.machine_id = d.machine_id
                                 AND d2.node_id != d.node_id
                                 AND (
                                     (e2.expires_at IS NOT NULL AND e2.expires_at > ?2)
                                     OR (d2.last_seen_at > d.last_seen_at)
                                     OR (d2.last_seen_at = d.last_seen_at AND d2.node_id > d.node_id)
                                 )
                           )
                       )",
                    params![group_id, now_str],
                )
                .map_err(map_sqlite_err)?;
            }
            tx.commit().map_err(map_sqlite_err)?;
            fetch_group_sync(conn, &group_id)?
                .ok_or_else(|| StoreError::NotFound("group missing after set_default".into()))
        })
        .await
    }

    pub(super) async fn delete_group_impl(
        &self,
        group_id: &str,
        actor_node_id: &str,
        now: DateTime<Utc>,
    ) -> Result<(Vec<(String, String)>, Vec<String>), StoreError> {
        let group_id = group_id.to_owned();
        let actor_node_id = actor_node_id.to_owned();
        let now_str = now.to_rfc3339();
        self.run(move |conn| {
            let group = fetch_group_sync(conn, &group_id)?
                .ok_or_else(|| StoreError::NotFound("group not found".into()))?;
            if group.is_account_mesh_all {
                return Err(StoreError::Forbidden(
                    "系统内置同账号组网全员群不可解散".into(),
                ));
            }
            let actor = fetch_member_sync(conn, &group_id, &actor_node_id, &now_str)?
                .ok_or_else(|| StoreError::Forbidden("not a member of this group".into()))?;
            if actor.role != GroupMemberRole::Owner && group.owner_node_id != actor_node_id {
                return Err(StoreError::Forbidden(
                    "only the group owner can dissolve this group".into(),
                ));
            }
            let mut blobs: Vec<(String, String)> = Vec::new();
            {
                let mut stmt = conn
                    .prepare(
                        "SELECT storage_key, storage_backend FROM group_files WHERE group_id = ?1",
                    )
                    .map_err(map_sqlite_err)?;
                let rows = stmt
                    .query_map(params![group_id], |row| {
                        Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
                    })
                    .map_err(map_sqlite_err)?;
                for row in rows {
                    blobs.push(row.map_err(map_sqlite_err)?);
                }
            }
            let mut members: Vec<String> = Vec::new();
            {
                let mut stmt = conn
                    .prepare("SELECT node_id FROM group_members WHERE group_id = ?1")
                    .map_err(map_sqlite_err)?;
                let rows = stmt
                    .query_map(params![group_id], |row| row.get::<_, String>(0))
                    .map_err(map_sqlite_err)?;
                for row in rows {
                    members.push(row.map_err(map_sqlite_err)?);
                }
            }
            let tx = conn.transaction().map_err(map_sqlite_err)?;
            for sql in [
                "DELETE FROM group_default_opt_outs WHERE group_id = ?1",
                "DELETE FROM group_event_mentions WHERE group_id = ?1",
                "DELETE FROM group_events WHERE group_id = ?1",
                "DELETE FROM group_summaries WHERE group_id = ?1",
                "DELETE FROM group_tasks WHERE group_id = ?1",
                "DELETE FROM group_join_requests WHERE group_id = ?1",
                "DELETE FROM group_files WHERE group_id = ?1",
                "DELETE FROM group_agents WHERE group_id = ?1",
                "DELETE FROM group_members WHERE group_id = ?1",
                "DELETE FROM groups WHERE id = ?1",
            ] {
                tx.execute(sql, params![group_id]).map_err(map_sqlite_err)?;
            }
            tx.commit().map_err(map_sqlite_err)?;
            Ok((blobs, members))
        })
        .await
    }

    pub(super) async fn list_groups_impl(
        &self,
        requester_node_id: &str,
        public_only: bool,
    ) -> Result<Vec<GroupView>, StoreError> {
        let requester_node_id = requester_node_id.to_owned();
        let now_str = Utc::now().to_rfc3339();
        self.run(move |conn| {
            let _ = ensure_default_groups_for_node_sync(conn, &requester_node_id, &now_str);
            let _ = ensure_account_mesh_all_group_sync(conn, &requester_node_id, &now_str);
            let sql = if public_only {
                "SELECT g.id, g.name, g.description, g.visibility, g.require_approval,
                        g.owner_node_id, g.owner_account_id, g.latest_seq, g.last_summary_seq,
                        g.created_at, g.updated_at,
                        (SELECT COUNT(*) FROM group_members gm JOIN devices d ON d.node_id = gm.node_id
                         WHERE gm.group_id = g.id AND d.revoked_at IS NULL) AS member_count,
                        g.is_default,
                        g.is_account_mesh_all
                 FROM groups g
                 WHERE g.visibility = 'public'
                    OR EXISTS (SELECT 1 FROM group_members gm WHERE gm.group_id = g.id AND gm.node_id = ?1)
                 ORDER BY g.is_account_mesh_all DESC, g.is_default DESC, g.updated_at DESC"
            } else {
                "SELECT g.id, g.name, g.description, g.visibility, g.require_approval,
                        g.owner_node_id, g.owner_account_id, g.latest_seq, g.last_summary_seq,
                        g.created_at, g.updated_at,
                        (SELECT COUNT(*) FROM group_members gm2 JOIN devices d ON d.node_id = gm2.node_id
                         WHERE gm2.group_id = g.id AND d.revoked_at IS NULL) AS member_count,
                        g.is_default,
                        g.is_account_mesh_all
                 FROM groups g
                 JOIN group_members gm ON gm.group_id = g.id
                 WHERE gm.node_id = ?1
                 ORDER BY g.is_account_mesh_all DESC, g.is_default DESC, g.updated_at DESC"
            };
            let mut stmt = conn.prepare(sql).map_err(map_sqlite_err)?;
            let rows = stmt
                .query_map(params![requester_node_id], read_group_row)
                .map_err(map_sqlite_err)?;
            let mut out = Vec::new();
            for row in rows {
                out.push(row.map_err(map_sqlite_err)?);
            }
            Ok(out)
        })
        .await
    }

    pub(super) async fn get_group_impl(&self, group_id: &str) -> Result<Option<GroupView>, StoreError> {
        let group_id = group_id.to_owned();
        self.run(move |conn| fetch_group_sync(conn, &group_id)).await
    }

    pub(super) async fn get_group_member_impl(
        &self,
        group_id: &str,
        node_id: &str,
        now: DateTime<Utc>,
    ) -> Result<Option<GroupMemberView>, StoreError> {
        let group_id = group_id.to_owned();
        let node_id = node_id.to_owned();
        let now_str = now.to_rfc3339();
        self.run(move |conn| fetch_member_sync(conn, &group_id, &node_id, &now_str))
            .await
    }

    pub(super) async fn list_group_members_impl(
        &self,
        group_id: &str,
        now: DateTime<Utc>,
    ) -> Result<Vec<GroupMemberView>, StoreError> {
        let group_id = group_id.to_owned();
        let now_str = now.to_rfc3339();
        self.run(move |conn| {
            let mut stmt = conn
                .prepare(
                    "SELECT gm.group_id, gm.node_id, d.account_id, d.name, gm.role, gm.speak_policy,
                            d.capabilities_json,
                            CASE WHEN e.expires_at IS NOT NULL AND e.expires_at > ?2 THEN 1 ELSE 0 END AS is_online,
                            gm.joined_at, d.last_seen_at, a.handle
                     FROM group_members gm
                     JOIN devices d ON d.node_id = gm.node_id
                     LEFT JOIN accounts a ON a.id = d.account_id
                     LEFT JOIN device_endpoints e ON e.node_id = d.node_id
                     WHERE gm.group_id = ?1 AND d.revoked_at IS NULL
                     ORDER BY gm.joined_at ASC",
                )
                .map_err(map_sqlite_err)?;
            let rows = stmt
                .query_map(params![group_id, now_str], read_member_row)
                .map_err(map_sqlite_err)?;
            let mut out = Vec::new();
            for row in rows {
                out.push(row.map_err(map_sqlite_err)?);
            }
            Ok(out)
        })
        .await
    }

    pub(super) async fn update_group_member_impl(
        &self,
        group_id: &str,
        target_node_id: &str,
        actor_node_id: &str,
        body: &UpdateGroupMemberBody,
        now: DateTime<Utc>,
    ) -> Result<GroupMemberView, StoreError> {
        let group_id = group_id.to_owned();
        let target_node_id = target_node_id.to_owned();
        let actor_node_id = actor_node_id.to_owned();
        let body = body.clone();
        let now_str = now.to_rfc3339();
        self.run(move |conn| {
            let actor = fetch_member_sync(conn, &group_id, &actor_node_id, &now_str)?
                .ok_or_else(|| StoreError::Forbidden("not a member of this group".into()))?;
            let target = fetch_member_sync(conn, &group_id, &target_node_id, &now_str)?
                .ok_or_else(|| StoreError::NotFound("target member not found".into()))?;

            let is_owner = actor.role == GroupMemberRole::Owner;
            let is_admin = matches!(actor.role, GroupMemberRole::Owner | GroupMemberRole::Admin);
            let is_self = actor_node_id == target_node_id;
            if !is_admin && !is_self {
                return Err(StoreError::Forbidden(
                    "not authorized to update another member".into(),
                ));
            }
            if let Some(requested_role) = body.role {
                if requested_role == GroupMemberRole::Owner {
                    return Err(StoreError::Forbidden(
                        "cannot assign owner role via member update".into(),
                    ));
                }
                if !is_owner {
                    return Err(StoreError::Forbidden(
                        "only group owner can change member roles".into(),
                    ));
                }
                if target.role == GroupMemberRole::Owner {
                    return Err(StoreError::Forbidden(
                        "cannot demote group owner".into(),
                    ));
                }
            }
            if let Some(requested_policy) = body.speak_policy {
                if !is_owner && target.role == GroupMemberRole::Owner {
                    return Err(StoreError::Forbidden(
                        "cannot change group owner's speak policy".into(),
                    ));
                }
                if !is_owner && !is_self && target.role == GroupMemberRole::Admin {
                    return Err(StoreError::Forbidden(
                        "only group owner can change an admin's speak policy".into(),
                    ));
                }
                if !is_admin && is_self {
                    if target.speak_policy == GroupSpeakPolicy::ReadOnly
                        && requested_policy != GroupSpeakPolicy::ReadOnly
                    {
                        return Err(StoreError::Forbidden(
                            "read-only member cannot change their own speak policy".into(),
                        ));
                    }
                    if speak_policy_rank(requested_policy) > speak_policy_rank(target.speak_policy) {
                        return Err(StoreError::Forbidden(
                            "members cannot upgrade their own speak policy".into(),
                        ));
                    }
                }
            }

            let next_role = role_str(body.role.unwrap_or(target.role));
            let next_policy = speak_policy_str(body.speak_policy.unwrap_or(target.speak_policy));
            conn.execute(
                "UPDATE group_members SET role = ?3, speak_policy = ?4
                 WHERE group_id = ?1 AND node_id = ?2",
                params![group_id, target_node_id, next_role, next_policy],
            )
            .map_err(map_sqlite_err)?;

            fetch_member_sync(conn, &group_id, &target_node_id, &now_str)?
                .ok_or_else(|| StoreError::NotFound("target member missing".into()))
        })
        .await
    }

    pub(super) async fn remove_group_member_impl(
        &self,
        group_id: &str,
        target_node_id: &str,
        actor_node_id: &str,
    ) -> Result<(), StoreError> {
        let group_id = group_id.to_owned();
        let target_node_id = target_node_id.to_owned();
        let actor_node_id = actor_node_id.to_owned();
        self.run(move |conn| {
            let now_str = Utc::now().to_rfc3339();
            let actor = fetch_member_sync(conn, &group_id, &actor_node_id, &now_str)?
                .ok_or_else(|| StoreError::Forbidden("not a member of this group".into()))?;
            let target = fetch_member_sync(conn, &group_id, &target_node_id, &now_str)?
                .ok_or_else(|| StoreError::NotFound("target member not found".into()))?;

            if target.role == GroupMemberRole::Owner {
                return Err(StoreError::Forbidden("cannot remove group owner".into()));
            }
            let is_owner = actor.role == GroupMemberRole::Owner;
            let is_admin = matches!(actor.role, GroupMemberRole::Owner | GroupMemberRole::Admin);
            let is_self = actor_node_id == target_node_id;
            if !is_self {
                if !is_admin {
                    return Err(StoreError::Forbidden(
                        "only owner/admin or the member themselves can leave/remove".into(),
                    ));
                }
                if target.role == GroupMemberRole::Admin && !is_owner {
                    return Err(StoreError::Forbidden(
                        "only group owner can remove an admin".into(),
                    ));
                }
            }

            let group_meta = fetch_group_sync(conn, &group_id)?;
            if group_meta
                .as_ref()
                .is_some_and(|g| g.is_account_mesh_all && target.account_id == g.owner_account_id)
            {
                return Err(StoreError::Forbidden(
                    "系统内置同账号组网全员群不支持退群或移除同账号设备".into(),
                ));
            }
            let is_default_group = group_meta.map(|g| g.is_default).unwrap_or(false);

            let tx = conn.transaction().map_err(map_sqlite_err)?;
            tx.execute(
                "DELETE FROM group_members WHERE group_id = ?1 AND node_id = ?2",
                params![group_id, target_node_id],
            )
            .map_err(map_sqlite_err)?;
            if is_default_group {
                tx.execute(
                    "INSERT OR REPLACE INTO group_default_opt_outs (group_id, node_id, opted_out_at)
                     VALUES (?1, ?2, ?3)",
                    params![group_id, target_node_id, now_str],
                )
                .map_err(map_sqlite_err)?;
            }
            append_event_tx(
                &tx,
                &group_id,
                EVENT_MEMBER_REMOVED,
                &actor.node_id,
                &actor.device_name,
                None,
                &format!("{} left/removed from group", target.device_name),
                &json!({ "removed_node_id": target.node_id }),
                &[],
                None,
                &now_str,
            )?;
            tx.commit().map_err(map_sqlite_err)?;
            Ok(())
        })
        .await
    }

    pub(super) async fn create_join_request_impl(
        &self,
        group_id: &str,
        requester: &DeviceRecord,
        message: &str,
    ) -> Result<JoinRequestView, StoreError> {
        let group_id = group_id.to_owned();
        let requester = requester.clone();
        let message = message.trim().chars().take(300).collect::<String>();
        self.run(move |conn| {
            let now_str = Utc::now().to_rfc3339();
            let group = fetch_group_sync(conn, &group_id)?
                .ok_or_else(|| StoreError::NotFound("group not found".into()))?;
            if group.is_account_mesh_all && requester.account_id != group.owner_account_id {
                return Err(StoreError::Forbidden(
                    "同账号组网全员群仅限本账号设备自动加入，不支持跨账号申请".into(),
                ));
            }

            if fetch_member_sync(conn, &group_id, &requester.node_id, &now_str)?.is_some() {
                return Err(StoreError::Conflict("already a member of this group".into()));
            }

            let existing_pending: Option<JoinRequestView> = conn
                .query_row(
                    "SELECT r.id, r.group_id, r.node_id, d.account_id, d.name, r.message,
                            r.status, r.created_at, r.reviewed_by_node_id, r.reviewed_at
                     FROM group_join_requests r
                     JOIN devices d ON d.node_id = r.node_id
                     WHERE r.group_id = ?1 AND r.node_id = ?2 AND r.status = 'pending'
                     LIMIT 1",
                    params![group_id, requester.node_id],
                    |r| {
                        let status_s: String = r.get(6)?;
                        Ok(JoinRequestView {
                            id: r.get(0)?,
                            group_id: r.get(1)?,
                            node_id: r.get(2)?,
                            account_id: r.get(3)?,
                            device_name: r.get(4)?,
                            message: r.get(5)?,
                            status: parse_join_status(&status_s),
                            created_at: r.get(7)?,
                            reviewed_by_node_id: r.get(8)?,
                            reviewed_at: r.get(9)?,
                        })
                    },
                )
                .optional()
                .map_err(map_sqlite_err)?;
            if let Some(pending) = existing_pending {
                return Ok(pending);
            }

            let req_id = format!("gjr_{}", &Uuid::new_v4().simple().to_string()[..16]);
            let auto_approve =
                group.visibility == GroupVisibility::Public && !group.require_approval;
            let status = if auto_approve {
                JoinRequestStatus::Approved
            } else {
                JoinRequestStatus::Pending
            };
            let reviewed_by = auto_approve.then(|| group.owner_node_id.clone());
            let reviewed_at = auto_approve.then(|| now_str.clone());

            let tx = conn.transaction().map_err(map_sqlite_err)?;
            tx.execute(
                "INSERT INTO group_join_requests
                    (id, group_id, node_id, message, status, created_at, reviewed_by_node_id, reviewed_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                params![
                    req_id,
                    group_id,
                    requester.node_id,
                    message,
                    join_status_str(status),
                    now_str,
                    reviewed_by,
                    reviewed_at,
                ],
            )
            .map_err(map_sqlite_err)?;

            if auto_approve {
                tx.execute(
                    "DELETE FROM group_default_opt_outs WHERE group_id = ?1 AND node_id = ?2",
                    params![group_id, requester.node_id],
                )
                .map_err(map_sqlite_err)?;
                tx.execute(
                    "INSERT OR IGNORE INTO group_members (group_id, node_id, role, speak_policy, joined_at)
                     VALUES (?1, ?2, 'member', 'mention_only', ?3)",
                    params![group_id, requester.node_id, now_str],
                )
                .map_err(map_sqlite_err)?;
                let replaced = replace_stale_same_machine_members_tx(
                    &tx,
                    &group_id,
                    &requester.node_id,
                    &now_str,
                )?;
                append_event_tx(
                    &tx,
                    &group_id,
                    EVENT_MEMBER_JOINED,
                    &requester.node_id,
                    &requester.name,
                    None,
                    &if replaced > 0 {
                        format!("{} 已重装并自动替换离线旧节点", requester.name)
                    } else {
                        format!("{} joined group", requester.name)
                    },
                    &json!({ "role": "member", "speak_policy": "mention_only", "replaced_stale": replaced }),
                    &[],
                    None,
                    &now_str,
                )?;
            }
            tx.commit().map_err(map_sqlite_err)?;

            Ok(JoinRequestView {
                id: req_id,
                group_id,
                node_id: requester.node_id,
                account_id: requester.account_id,
                device_name: requester.name,
                message,
                status,
                created_at: now_str,
                reviewed_by_node_id: reviewed_by,
                reviewed_at,
            })
        })
        .await
    }

    pub(super) async fn list_join_requests_impl(
        &self,
        group_id: &str,
    ) -> Result<Vec<JoinRequestView>, StoreError> {
        let group_id = group_id.to_owned();
        self.run(move |conn| {
            let mut stmt = conn
                .prepare(
                    "SELECT r.id, r.group_id, r.node_id, d.account_id, d.name, r.message,
                            r.status, r.created_at, r.reviewed_by_node_id, r.reviewed_at
                     FROM group_join_requests r
                     JOIN devices d ON d.node_id = r.node_id
                     WHERE r.group_id = ?1
                     ORDER BY r.created_at DESC",
                )
                .map_err(map_sqlite_err)?;
            let rows = stmt
                .query_map(params![group_id], |r| {
                    let status_s: String = r.get(6)?;
                    Ok(JoinRequestView {
                        id: r.get(0)?,
                        group_id: r.get(1)?,
                        node_id: r.get(2)?,
                        account_id: r.get(3)?,
                        device_name: r.get(4)?,
                        message: r.get(5)?,
                        status: parse_join_status(&status_s),
                        created_at: r.get(7)?,
                        reviewed_by_node_id: r.get(8)?,
                        reviewed_at: r.get(9)?,
                    })
                })
                .map_err(map_sqlite_err)?;
            let mut out = Vec::new();
            for row in rows {
                out.push(row.map_err(map_sqlite_err)?);
            }
            Ok(out)
        })
        .await
    }

    pub(super) async fn review_join_request_impl(
        &self,
        group_id: &str,
        request_id: &str,
        reviewer_node_id: &str,
        body: &ReviewJoinRequestBody,
    ) -> Result<JoinRequestView, StoreError> {
        let group_id = group_id.to_owned();
        let request_id = request_id.to_owned();
        let reviewer_node_id = reviewer_node_id.to_owned();
        let body = body.clone();
        self.run(move |conn| {
            let now_str = Utc::now().to_rfc3339();
            let reviewer = fetch_member_sync(conn, &group_id, &reviewer_node_id, &now_str)?
                .ok_or_else(|| StoreError::Forbidden("reviewer is not a member of this group".into()))?;
            if !matches!(reviewer.role, GroupMemberRole::Owner | GroupMemberRole::Admin) {
                return Err(StoreError::Forbidden(
                    "only group owner/admin can review join requests".into(),
                ));
            }

            let row: Option<JoinRequestView> = conn
                .query_row(
                    "SELECT r.id, r.group_id, r.node_id, d.account_id, d.name, r.message,
                            r.status, r.created_at, r.reviewed_by_node_id, r.reviewed_at
                     FROM group_join_requests r
                     JOIN devices d ON d.node_id = r.node_id
                     WHERE r.id = ?1 AND r.group_id = ?2",
                    params![request_id, group_id],
                    |r| {
                        let status_s: String = r.get(6)?;
                        Ok(JoinRequestView {
                            id: r.get(0)?,
                            group_id: r.get(1)?,
                            node_id: r.get(2)?,
                            account_id: r.get(3)?,
                            device_name: r.get(4)?,
                            message: r.get(5)?,
                            status: parse_join_status(&status_s),
                            created_at: r.get(7)?,
                            reviewed_by_node_id: r.get(8)?,
                            reviewed_at: r.get(9)?,
                        })
                    },
                )
                .optional()
                .map_err(map_sqlite_err)?;
            let mut req_view =
                row.ok_or_else(|| StoreError::NotFound("join request not found".into()))?;
            if req_view.status != JoinRequestStatus::Pending {
                return Err(StoreError::Conflict(
                    "join request already reviewed".into(),
                ));
            }

            let next_status = if body.approve {
                JoinRequestStatus::Approved
            } else {
                JoinRequestStatus::Rejected
            };
            let assigned_role = match body.role.unwrap_or(GroupMemberRole::Member) {
                GroupMemberRole::Owner => GroupMemberRole::Admin,
                other => other,
            };
            let assigned_policy = body.speak_policy.unwrap_or(GroupSpeakPolicy::MentionOnly);

            let tx = conn.transaction().map_err(map_sqlite_err)?;
            tx.execute(
                "UPDATE group_join_requests
                 SET status = ?3, reviewed_by_node_id = ?4, reviewed_at = ?5
                 WHERE id = ?1 AND group_id = ?2 AND status = 'pending'",
                params![
                    request_id,
                    group_id,
                    join_status_str(next_status),
                    reviewer_node_id,
                    now_str,
                ],
            )
            .map_err(map_sqlite_err)?;

            if body.approve {
                tx.execute(
                    "INSERT INTO group_members (group_id, node_id, role, speak_policy, joined_at)
                     VALUES (?1, ?2, ?3, ?4, ?5)
                     ON CONFLICT(group_id, node_id) DO UPDATE SET
                       role = excluded.role,
                       speak_policy = excluded.speak_policy",
                    params![
                        group_id,
                        req_view.node_id,
                        role_str(assigned_role),
                        speak_policy_str(assigned_policy),
                        now_str,
                    ],
                )
                .map_err(map_sqlite_err)?;

                let replaced = replace_stale_same_machine_members_tx(
                    &tx,
                    &group_id,
                    &req_view.node_id,
                    &now_str,
                )?;

                append_event_tx(
                    &tx,
                    &group_id,
                    EVENT_MEMBER_JOINED,
                    &reviewer.node_id,
                    &reviewer.device_name,
                    None,
                    &if replaced > 0 {
                        format!("{} 已重装并自动替换离线旧节点", req_view.device_name)
                    } else {
                        format!("{} approved {} into group", reviewer.device_name, req_view.device_name)
                    },
                    &json!({
                        "member_node_id": req_view.node_id,
                        "role": role_str(assigned_role),
                        "speak_policy": speak_policy_str(assigned_policy),
                        "replaced_stale": replaced,
                    }),
                    &[GroupMention {
                        node_id: req_view.node_id.clone(),
                        agent_id: None,
                    }],
                    None,
                    &now_str,
                )?;
            }

            tx.commit().map_err(map_sqlite_err)?;
            req_view.status = next_status;
            req_view.reviewed_by_node_id = Some(reviewer_node_id);
            req_view.reviewed_at = Some(now_str);
            Ok(req_view)
        })
        .await
    }

    pub(super) async fn append_group_event_impl(
        &self,
        group_id: &str,
        sender: &DeviceRecord,
        req: &PostGroupEventRequest,
    ) -> Result<GroupEventView, StoreError> {
        let group_id = group_id.to_owned();
        let sender = sender.clone();
        let req = req.clone();
        self.run(move |conn| {
            let now_str = Utc::now().to_rfc3339();
            let member = fetch_member_sync(conn, &group_id, &sender.node_id, &now_str)?
                .ok_or_else(|| StoreError::Forbidden("not a member of this group".into()))?;
            if member.speak_policy == GroupSpeakPolicy::ReadOnly {
                return Err(StoreError::Forbidden(
                    "read-only group member cannot post events".into(),
                ));
            }
            let kind = req.kind.trim();
            if !ALLOWED_CLIENT_EVENT_KINDS.contains(&kind) {
                return Err(StoreError::InvalidInput(format!(
                    "unsupported or reserved event kind '{kind}'"
                )));
            }

            let active_members: HashSet<String> = {
                let mut mstmt = conn
                    .prepare(
                        "SELECT gm.node_id
                         FROM group_members gm
                         JOIN devices d ON d.node_id = gm.node_id
                         WHERE gm.group_id = ?1 AND d.revoked_at IS NULL",
                    )
                    .map_err(map_sqlite_err)?;
                let rows = mstmt
                    .query_map(params![group_id], |r| r.get::<_, String>(0))
                    .map_err(map_sqlite_err)?;
                let mut set = HashSet::new();
                for row in rows {
                    set.insert(row.map_err(map_sqlite_err)?);
                }
                set
            };
            let mut filtered_mentions: Vec<GroupMention> = Vec::new();
            for m in &req.mentions {
                let clean_node = m.node_id.trim();
                if clean_node.is_empty() || !active_members.contains(clean_node) {
                    continue;
                }
                let clean_agent = m
                    .agent_id
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(|s| s.chars().take(128).collect::<String>());
                if filtered_mentions
                    .iter()
                    .any(|x| x.node_id == clean_node && x.agent_id == clean_agent)
                {
                    continue;
                }
                filtered_mentions.push(GroupMention {
                    node_id: clean_node.to_owned(),
                    agent_id: clean_agent,
                });
                if filtered_mentions.len() >= MAX_CLIENT_EVENT_MENTIONS {
                    break;
                }
            }

            let tx = conn.transaction().map_err(map_sqlite_err)?;
            let ev = append_event_tx(
                &tx,
                &group_id,
                kind,
                &sender.node_id,
                &sender.name,
                req.task_id.as_deref(),
                &req.body,
                &req.payload,
                &filtered_mentions,
                req.artifact.as_ref(),
                &now_str,
            )?;
            tx.commit().map_err(map_sqlite_err)?;
            Ok(ev)
        })
        .await
    }

    pub(super) async fn pull_group_catchup_impl(
        &self,
        group_id: &str,
        requester_node_id: &str,
        after_seq: i64,
        before_seq: Option<i64>,
        limit: u32,
        now: DateTime<Utc>,
    ) -> Result<GroupCatchupResponse, StoreError> {
        let group_id = group_id.to_owned();
        let requester_node_id = requester_node_id.to_owned();
        let w = after_seq.max(0);
        let lim = limit.clamp(1, 200) as i64;
        let now_str = now.to_rfc3339();

        self.run(move |conn| {
            let _member = fetch_member_sync(conn, &group_id, &requester_node_id, &now_str)?
                .ok_or_else(|| StoreError::Forbidden("not a member of this group".into()))?;
            let group = fetch_group_sync(conn, &group_id)?
                .ok_or_else(|| StoreError::NotFound("group not found".into()))?;

            let s = group.last_summary_seq;
            let l = group.latest_seq;

            let summary = if before_seq.is_none() && w < s && s > 0 {
                conn.query_row(
                    "SELECT group_id, from_seq, to_seq, summary_text, author_node_id, created_at
                     FROM group_summaries
                     WHERE group_id = ?1 AND to_seq = ?2",
                    params![group_id, s],
                    |r| {
                        Ok(GroupSummaryView {
                            group_id: r.get(0)?,
                            from_seq: r.get(1)?,
                            to_seq: r.get(2)?,
                            summary_text: r.get(3)?,
                            author_node_id: r.get(4)?,
                            created_at: r.get(5)?,
                        })
                    },
                )
                .optional()
                .map_err(map_sqlite_err)?
            } else {
                None
            };

            let (events, has_more) = if let Some(b) = before_seq {
                let b_clean = b.max(0);
                let mut ev_stmt = conn
                    .prepare(
                        "SELECT group_id, seq, kind, sender_node_id, sender_name, task_id, body,
                                payload_json, mentions_json, artifact_json, created_at
                         FROM group_events
                         WHERE group_id = ?1 AND seq > ?2 AND seq < ?3
                         ORDER BY seq DESC
                         LIMIT ?4",
                    )
                    .map_err(map_sqlite_err)?;
                let mut rows: Vec<GroupEventView> = ev_stmt
                    .query_map(params![group_id, w, b_clean, lim + 1], read_event_row)
                    .map_err(map_sqlite_err)?
                    .collect::<Result<Vec<_>, _>>()
                    .map_err(map_sqlite_err)?;
                drop(ev_stmt);
                let more = rows.len() > lim as usize;
                if more {
                    rows.truncate(lim as usize);
                }
                rows.reverse();
                (rows, more)
            } else if w <= 0 {
                let tail_after = w.max(s);
                let mut ev_stmt = conn
                    .prepare(
                        "SELECT group_id, seq, kind, sender_node_id, sender_name, task_id, body,
                                payload_json, mentions_json, artifact_json, created_at
                         FROM group_events
                         WHERE group_id = ?1 AND seq > ?2
                         ORDER BY seq DESC
                         LIMIT ?3",
                    )
                    .map_err(map_sqlite_err)?;
                let mut rows: Vec<GroupEventView> = ev_stmt
                    .query_map(params![group_id, tail_after, lim + 1], read_event_row)
                    .map_err(map_sqlite_err)?
                    .collect::<Result<Vec<_>, _>>()
                    .map_err(map_sqlite_err)?;
                drop(ev_stmt);
                let more = rows.len() > lim as usize;
                if more {
                    rows.truncate(lim as usize);
                }
                rows.reverse();
                (rows, more)
            } else {
                let tail_after = w.max(s);
                let mut ev_stmt = conn
                    .prepare(
                        "SELECT group_id, seq, kind, sender_node_id, sender_name, task_id, body,
                                payload_json, mentions_json, artifact_json, created_at
                         FROM group_events
                         WHERE group_id = ?1 AND seq > ?2
                         ORDER BY seq ASC
                         LIMIT ?3",
                    )
                    .map_err(map_sqlite_err)?;
                let mut rows: Vec<GroupEventView> = ev_stmt
                    .query_map(params![group_id, tail_after, lim + 1], read_event_row)
                    .map_err(map_sqlite_err)?
                    .collect::<Result<Vec<_>, _>>()
                    .map_err(map_sqlite_err)?;
                drop(ev_stmt);
                let more = rows.len() > lim as usize;
                if more {
                    rows.truncate(lim as usize);
                }
                (rows, more)
            };

            let mut m_stmt = conn
                .prepare(
                    "SELECT e.group_id, e.seq, e.kind, e.sender_node_id, e.sender_name, e.task_id,
                            e.body, e.payload_json, e.mentions_json, e.artifact_json, e.created_at
                     FROM group_event_mentions m
                     JOIN group_events e ON e.group_id = m.group_id AND e.seq = m.seq
                     WHERE m.group_id = ?1 AND m.mentioned_node_id = ?2 AND m.seq > ?3
                     ORDER BY m.seq ASC
                     LIMIT 100",
                )
                .map_err(map_sqlite_err)?;
            let mention_events: Vec<GroupEventView> = m_stmt
                .query_map(params![group_id, requester_node_id, w], read_event_row)
                .map_err(map_sqlite_err)?
                .collect::<Result<Vec<_>, _>>()
                .map_err(map_sqlite_err)?;
            drop(m_stmt);

            // Deterministic 0-token rule aggregation over (W, L].
            let msg_count: i64 = conn
                .query_row(
                    "SELECT COUNT(*) FROM group_events
                     WHERE group_id = ?1 AND seq > ?2 AND kind = 'message'",
                    params![group_id, w],
                    |r| r.get(0),
                )
                .unwrap_or(0);
            let task_count: i64 = conn
                .query_row(
                    "SELECT COUNT(*) FROM group_events
                     WHERE group_id = ?1 AND seq > ?2 AND kind LIKE 'task.%' OR (group_id = ?1 AND seq > ?2 AND kind = 'result.submit')",
                    params![group_id, w],
                    |r| r.get(0),
                )
                .unwrap_or(0);
            let open_tasks: i64 = conn
                .query_row(
                    "SELECT COUNT(*) FROM group_tasks WHERE group_id = ?1 AND status IN ('open', 'claimed', 'submitted')",
                    params![group_id],
                    |r| r.get(0),
                )
                .unwrap_or(0);

            let total_delta = (l - w).max(0);
            let rule_digest = if total_delta == 0 {
                format!("No new events after W={w}; open/active tasks={open_tasks}.")
            } else {
                format!(
                    "Window ({w}, {l}] summary@{s}: {total_delta} events ({msg_count} chat, {task_count} task updates, {} @mentions for self); active_tasks={open_tasks}.",
                    mention_events.len()
                )
            };

            Ok(GroupCatchupResponse {
                group_id,
                watermark_w: w,
                summary_seq_s: s,
                latest_seq_l: l,
                summary,
                rule_digest,
                events,
                mention_events,
                has_more,
                typing_agents: Vec::new(),
            })
        })
        .await
    }

    pub(super) async fn write_group_summary_impl(
        &self,
        group_id: &str,
        author: &DeviceRecord,
        req: &PostGroupSummaryRequest,
    ) -> Result<GroupSummaryView, StoreError> {
        let group_id = group_id.to_owned();
        let author = author.clone();
        let req = req.clone();
        self.run(move |conn| {
            let now_str = Utc::now().to_rfc3339();
            let member = fetch_member_sync(conn, &group_id, &author.node_id, &now_str)?
                .ok_or_else(|| StoreError::Forbidden("not a member of this group".into()))?;
            if !matches!(member.role, GroupMemberRole::Owner | GroupMemberRole::Admin) {
                return Err(StoreError::Forbidden(
                    "only group owner or admin can post summary checkpoints".into(),
                ));
            }
            if member.speak_policy == GroupSpeakPolicy::ReadOnly {
                return Err(StoreError::Forbidden(
                    "read-only member cannot post summary checkpoints".into(),
                ));
            }
            let group = fetch_group_sync(conn, &group_id)?
                .ok_or_else(|| StoreError::NotFound("group not found".into()))?;
            if req.from_seq < 0 || req.to_seq < req.from_seq || req.to_seq > group.latest_seq {
                return Err(StoreError::InvalidInput(format!(
                    "invalid summary range [{}..={}] for latest_seq={}",
                    req.from_seq, req.to_seq, group.latest_seq
                )));
            }
            let summary_text = req.summary_text.trim().to_owned();
            if summary_text.is_empty() || summary_text.len() > MAX_EVENT_BODY_BYTES {
                return Err(StoreError::InvalidInput("invalid summary_text length".into()));
            }

            let tx = conn.transaction().map_err(map_sqlite_err)?;
            tx.execute(
                "INSERT INTO group_summaries (group_id, from_seq, to_seq, summary_text, author_node_id, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                 ON CONFLICT(group_id, to_seq) DO UPDATE SET
                   from_seq = excluded.from_seq,
                   summary_text = excluded.summary_text,
                   author_node_id = excluded.author_node_id,
                   created_at = excluded.created_at",
                params![group_id, req.from_seq, req.to_seq, summary_text, author.node_id, now_str],
            )
            .map_err(map_sqlite_err)?;

            tx.execute(
                "UPDATE groups
                 SET last_summary_seq = MAX(last_summary_seq, ?2), updated_at = ?3
                 WHERE id = ?1",
                params![group_id, req.to_seq, now_str],
            )
            .map_err(map_sqlite_err)?;

            append_event_tx(
                &tx,
                &group_id,
                EVENT_SUMMARY_CHECKPOINT,
                &author.node_id,
                &author.name,
                None,
                &summary_text,
                &json!({
                    "from_seq": req.from_seq,
                    "to_seq": req.to_seq,
                }),
                &[],
                None,
                &now_str,
            )?;

            tx.commit().map_err(map_sqlite_err)?;
            Ok(GroupSummaryView {
                group_id,
                from_seq: req.from_seq,
                to_seq: req.to_seq,
                summary_text,
                author_node_id: author.node_id,
                created_at: now_str,
            })
        })
        .await
    }

    pub(super) async fn reclaim_expired_tasks_impl(
        &self,
        group_id: &str,
        now: DateTime<Utc>,
    ) -> Result<Vec<GroupTaskView>, StoreError> {
        let group_id = group_id.to_owned();
        self.run(move |conn| {
            let tx = conn.transaction().map_err(map_sqlite_err)?;
            let reclaimed = reclaim_expired_tasks_tx(&tx, &group_id, now)?;
            tx.commit().map_err(map_sqlite_err)?;
            Ok(reclaimed)
        })
        .await
    }

    pub(super) async fn list_group_tasks_impl(
        &self,
        group_id: &str,
        now: DateTime<Utc>,
    ) -> Result<Vec<GroupTaskView>, StoreError> {
        let group_id = group_id.to_owned();
        self.run(move |conn| {
            let tx = conn.transaction().map_err(map_sqlite_err)?;
            let _ = reclaim_expired_tasks_tx(&tx, &group_id, now)?;
            tx.commit().map_err(map_sqlite_err)?;

            let mut stmt = conn
                .prepare(
                    "SELECT id, group_id, title, description, required_capability, creator_node_id,
                            target_node_id, assignee_node_id, status, claim_expires_at,
                            result_summary, result_output_json, artifact_json, created_at, updated_at
                     FROM group_tasks
                     WHERE group_id = ?1
                     ORDER BY created_at DESC",
                )
                .map_err(map_sqlite_err)?;
            let tasks = stmt
                .query_map(params![group_id], read_task_row)
                .map_err(map_sqlite_err)?
                .collect::<Result<Vec<_>, _>>()
                .map_err(map_sqlite_err)?;
            Ok(tasks)
        })
        .await
    }

    pub(super) async fn create_group_task_impl(
        &self,
        group_id: &str,
        creator: &DeviceRecord,
        req: &CreateGroupTaskRequest,
    ) -> Result<(GroupTaskView, GroupEventView), StoreError> {
        let group_id = group_id.to_owned();
        let creator = creator.clone();
        let req = req.clone();
        self.run(move |conn| {
            let now_str = Utc::now().to_rfc3339();
            let member = fetch_member_sync(conn, &group_id, &creator.node_id, &now_str)?
                .ok_or_else(|| StoreError::Forbidden("not a member of this group".into()))?;
            if member.speak_policy == GroupSpeakPolicy::ReadOnly {
                return Err(StoreError::Forbidden(
                    "read-only member cannot create tasks".into(),
                ));
            }
            let title = req.title.trim().to_owned();
            if title.is_empty() || title.chars().count() > 160 {
                return Err(StoreError::InvalidInput(
                    "task title must be 1..=160 chars".into(),
                ));
            }
            let desc = req.description.trim().to_owned();
            if desc.len() > MAX_EVENT_BODY_BYTES {
                return Err(StoreError::InvalidInput("task description too large".into()));
            }

            let task_id = format!("gtask_{}", &Uuid::new_v4().simple().to_string()[..16]);
            let claim_ttl = req.claim_ttl_secs.unwrap_or(300).clamp(1, 86_400);
            let target_node = req
                .target_node_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned);
            let req_cap = req
                .required_capability
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned);

            let mut mentions = req.mentions.clone();
            if let Some(ref target) = target_node {
                if !mentions.iter().any(|m| m.node_id == *target) {
                    mentions.push(GroupMention {
                        node_id: target.clone(),
                        agent_id: None,
                    });
                }
            }

            let tx = conn.transaction().map_err(map_sqlite_err)?;
            tx.execute(
                "INSERT INTO group_tasks
                    (id, group_id, title, description, required_capability, creator_node_id,
                     target_node_id, assignee_node_id, status, claim_ttl_secs, claim_expires_at,
                     result_summary, result_output_json, artifact_json, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, NULL, 'open', ?8, NULL, NULL, 'null', NULL, ?9, ?9)",
                params![
                    task_id,
                    group_id,
                    title,
                    desc,
                    req_cap,
                    creator.node_id,
                    target_node,
                    claim_ttl,
                    now_str,
                ],
            )
            .map_err(map_sqlite_err)?;

            let event = append_event_tx(
                &tx,
                &group_id,
                EVENT_TASK_CREATE,
                &creator.node_id,
                &creator.name,
                Some(&task_id),
                &format!("Task created: {title}\n{desc}"),
                &json!({
                    "task_id": task_id,
                    "title": title,
                    "required_capability": req_cap,
                    "target_node_id": target_node,
                    "claim_ttl_secs": claim_ttl,
                }),
                &mentions,
                None,
                &now_str,
            )?;

            tx.commit().map_err(map_sqlite_err)?;
            let task = fetch_task_sync(conn, &group_id, &task_id)?
                .ok_or_else(|| StoreError::Storage("task missing after insert".into()))?;
            Ok((task, event))
        })
        .await
    }

    pub(super) async fn claim_group_task_impl(
        &self,
        group_id: &str,
        task_id: &str,
        claimer: &DeviceRecord,
        lease_secs: Option<i64>,
    ) -> Result<(GroupTaskView, GroupEventView), StoreError> {
        let group_id = group_id.to_owned();
        let task_id = task_id.to_owned();
        let claimer = claimer.clone();
        self.run(move |conn| {
            let now = Utc::now();
            let now_str = now.to_rfc3339();
            let member = fetch_member_sync(conn, &group_id, &claimer.node_id, &now_str)?
                .ok_or_else(|| StoreError::Forbidden("not a member of this group".into()))?;
            if member.speak_policy == GroupSpeakPolicy::ReadOnly {
                return Err(StoreError::Forbidden(
                    "read-only member cannot claim tasks".into(),
                ));
            }

            let tx = conn.transaction().map_err(map_sqlite_err)?;
            let _ = reclaim_expired_tasks_tx(&tx, &group_id, now)?;

            let (status_s, target_node, default_ttl, title): (String, Option<String>, i64, String) = tx
                .query_row(
                    "SELECT status, target_node_id, claim_ttl_secs, title
                     FROM group_tasks
                     WHERE group_id = ?1 AND id = ?2",
                    params![group_id, task_id],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
                )
                .optional()
                .map_err(map_sqlite_err)?
                .ok_or_else(|| StoreError::NotFound("group task not found".into()))?;

            if status_s != "open" {
                return Err(StoreError::Conflict(format!(
                    "task is '{status_s}', expected 'open'"
                )));
            }
            if let Some(ref target) = target_node {
                if target != &claimer.node_id {
                    return Err(StoreError::Forbidden(
                        "task is targeted to a specific node".into(),
                    ));
                }
            }

            let eff_lease = lease_secs.unwrap_or(default_ttl).clamp(1, 86_400);
            let exp_str = (now + Duration::seconds(eff_lease)).to_rfc3339();
            let updated = tx
                .execute(
                    "UPDATE group_tasks
                     SET status = 'claimed', assignee_node_id = ?3, claim_expires_at = ?4, updated_at = ?5
                     WHERE group_id = ?1 AND id = ?2 AND status = 'open'",
                    params![group_id, task_id, claimer.node_id, exp_str, now_str],
                )
                .map_err(map_sqlite_err)?;
            if updated == 0 {
                return Err(StoreError::Conflict("task was claimed concurrently".into()));
            }

            let event = append_event_tx(
                &tx,
                &group_id,
                EVENT_TASK_CLAIM,
                &claimer.node_id,
                &claimer.name,
                Some(&task_id),
                &format!("{} claimed task '{}'", claimer.name, title),
                &json!({
                    "task_id": task_id,
                    "claim_expires_at": exp_str,
                }),
                &[],
                None,
                &now_str,
            )?;

            tx.commit().map_err(map_sqlite_err)?;
            let task = fetch_task_sync(conn, &group_id, &task_id)?
                .ok_or_else(|| StoreError::NotFound("task missing after claim".into()))?;
            Ok((task, event))
        })
        .await
    }

    pub(super) async fn submit_group_task_impl(
        &self,
        group_id: &str,
        task_id: &str,
        submitter: &DeviceRecord,
        req: &SubmitGroupTaskResultRequest,
    ) -> Result<(GroupTaskView, GroupEventView), StoreError> {
        let group_id = group_id.to_owned();
        let task_id = task_id.to_owned();
        let submitter = submitter.clone();
        let req = req.clone();
        self.run(move |conn| {
            let now = Utc::now();
            let now_str = now.to_rfc3339();
            let _member = fetch_member_sync(conn, &group_id, &submitter.node_id, &now_str)?
                .ok_or_else(|| StoreError::Forbidden("not a member of this group".into()))?;

            let summary = req.summary.trim().to_owned();
            if summary.is_empty() || summary.len() > MAX_EVENT_BODY_BYTES {
                return Err(StoreError::InvalidInput("invalid result summary".into()));
            }
            if let Some(ref art) = req.artifact {
                if let Some(inline) = art.inline_text.as_deref() {
                    if inline.len() > MAX_INLINE_ARTIFACT_BYTES {
                        return Err(StoreError::InvalidInput(
                            "inline artifact too large; use /astmora/xfer/1".into(),
                        ));
                    }
                }
            }

            let tx = conn.transaction().map_err(map_sqlite_err)?;
            let _ = reclaim_expired_tasks_tx(&tx, &group_id, now)?;

            let task = fetch_task_sync(&tx, &group_id, &task_id)?
                .ok_or_else(|| StoreError::NotFound("group task not found".into()))?;
            if task.status != GroupTaskStatus::Claimed {
                return Err(StoreError::Conflict(format!(
                    "task is '{:?}', expected Claimed",
                    task.status
                )));
            }
            if task.assignee_node_id.as_deref() != Some(submitter.node_id.as_str()) {
                return Err(StoreError::Forbidden(
                    "only the claiming assignee can submit task results".into(),
                ));
            }

            let output_json = serde_json::to_string(&req.output).unwrap_or_else(|_| "null".into());
            let artifact_json = req
                .artifact
                .as_ref()
                .and_then(|a| serde_json::to_string(a).ok());
            tx.execute(
                "UPDATE group_tasks
                 SET status = 'submitted', claim_expires_at = NULL,
                     result_summary = ?3, result_output_json = ?4, artifact_json = ?5, updated_at = ?6
                 WHERE group_id = ?1 AND id = ?2",
                params![group_id, task_id, summary, output_json, artifact_json, now_str],
            )
            .map_err(map_sqlite_err)?;

            let event = append_event_tx(
                &tx,
                &group_id,
                EVENT_RESULT_SUBMIT,
                &submitter.node_id,
                &submitter.name,
                Some(&task_id),
                &summary,
                &json!({
                    "task_id": task_id,
                    "output": req.output,
                }),
                &[GroupMention {
                    node_id: task.creator_node_id.clone(),
                    agent_id: None,
                }],
                req.artifact.as_ref(),
                &now_str,
            )?;

            tx.commit().map_err(map_sqlite_err)?;
            let updated = fetch_task_sync(conn, &group_id, &task_id)?
                .ok_or_else(|| StoreError::NotFound("task missing after submit".into()))?;
            Ok((updated, event))
        })
        .await
    }

    pub(super) async fn review_group_task_impl(
        &self,
        group_id: &str,
        task_id: &str,
        reviewer: &DeviceRecord,
        req: &ReviewGroupTaskRequest,
    ) -> Result<(GroupTaskView, GroupEventView), StoreError> {
        let group_id = group_id.to_owned();
        let task_id = task_id.to_owned();
        let reviewer = reviewer.clone();
        let req = req.clone();
        self.run(move |conn| {
            let now_str = Utc::now().to_rfc3339();
            let member = fetch_member_sync(conn, &group_id, &reviewer.node_id, &now_str)?
                .ok_or_else(|| StoreError::Forbidden("not a member of this group".into()))?;
            let task = fetch_task_sync(conn, &group_id, &task_id)?
                .ok_or_else(|| StoreError::NotFound("group task not found".into()))?;
            if task.status != GroupTaskStatus::Submitted {
                return Err(StoreError::Conflict(format!(
                    "task is '{:?}', expected Submitted",
                    task.status
                )));
            }
            let is_creator = task.creator_node_id == reviewer.node_id;
            let is_admin = matches!(member.role, GroupMemberRole::Owner | GroupMemberRole::Admin);
            if !is_creator && !is_admin {
                return Err(StoreError::Forbidden(
                    "only task creator or group owner/admin can review results".into(),
                ));
            }

            let next_status = if req.accept {
                GroupTaskStatus::Accepted
            } else {
                GroupTaskStatus::Rejected
            };
            let ev_kind = if req.accept {
                EVENT_TASK_ACCEPT
            } else {
                EVENT_TASK_REJECT
            };

            let tx = conn.transaction().map_err(map_sqlite_err)?;
            tx.execute(
                "UPDATE group_tasks SET status = ?3, updated_at = ?4 WHERE group_id = ?1 AND id = ?2",
                params![group_id, task_id, task_status_str(next_status), now_str],
            )
            .map_err(map_sqlite_err)?;

            let mut mentions = Vec::new();
            if let Some(ref assignee) = task.assignee_node_id {
                mentions.push(GroupMention {
                    node_id: assignee.clone(),
                    agent_id: None,
                });
            }
            let note = req
                .note
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(if req.accept { "accepted" } else { "rejected" });
            let event = append_event_tx(
                &tx,
                &group_id,
                ev_kind,
                &reviewer.node_id,
                &reviewer.name,
                Some(&task_id),
                note,
                &json!({ "task_id": task_id, "accept": req.accept }),
                &mentions,
                None,
                &now_str,
            )?;

            tx.commit().map_err(map_sqlite_err)?;
            let updated = fetch_task_sync(conn, &group_id, &task_id)?
                .ok_or_else(|| StoreError::NotFound("task missing after review".into()))?;
            Ok((updated, event))
        })
        .await
    }

    pub(super) async fn list_group_agents_impl(
        &self,
        group_id: &str,
        now: DateTime<Utc>,
    ) -> Result<Vec<GroupAgentView>, StoreError> {
        let group_id = group_id.to_owned();
        let now_str = now.to_rfc3339();
        self.run(move |conn| {
            let mut stmt = conn
                .prepare(
                    "SELECT ga.group_id, ga.node_id, ga.agent_id, ga.agent_name, ga.nickname, ga.role,
                            d.name,
                            CASE WHEN e.expires_at IS NOT NULL AND e.expires_at > ?2 THEN 1 ELSE 0 END AS online,
                            ga.added_by_node_id, ga.created_at
                     FROM group_agents ga
                     JOIN group_members gm ON gm.group_id = ga.group_id AND gm.node_id = ga.node_id
                     JOIN devices d ON d.node_id = ga.node_id
                     LEFT JOIN device_endpoints e ON e.node_id = d.node_id
                     WHERE ga.group_id = ?1 AND d.revoked_at IS NULL
                     ORDER BY ga.created_at ASC",
                )
                .map_err(map_sqlite_err)?;
            let rows = stmt
                .query_map(params![group_id, now_str], |r| {
                    let online_i: i64 = r.get(7)?;
                    let nick_raw: String = r.get(4)?;
                    let nickname = if nick_raw.trim().is_empty() {
                        None
                    } else {
                        Some(nick_raw.trim().to_owned())
                    };
                    Ok(GroupAgentView {
                        group_id: r.get(0)?,
                        node_id: r.get(1)?,
                        agent_id: r.get(2)?,
                        agent_name: r.get(3)?,
                        nickname,
                        role: r.get(5)?,
                        device_name: r.get(6)?,
                        online: online_i != 0,
                        added_by_node_id: r.get(8)?,
                        created_at: r.get(9)?,
                    })
                })
                .map_err(map_sqlite_err)?;
            rows.collect::<Result<Vec<_>, _>>().map_err(map_sqlite_err)
        })
        .await
    }

    pub(super) async fn add_group_agent_impl(
        &self,
        group_id: &str,
        host: &DeviceRecord,
        req: &AddGroupAgentRequest,
        now: DateTime<Utc>,
    ) -> Result<GroupAgentView, StoreError> {
        let group_id = group_id.to_owned();
        let host = host.clone();
        let agent_id = req.agent_id.trim().to_owned();
        if agent_id.is_empty() || agent_id.len() > 80 {
            return Err(StoreError::InvalidInput("invalid agent_id".into()));
        }
        let agent_name = {
            let trimmed = req.agent_name.trim();
            if trimmed.is_empty() {
                agent_id.clone()
            } else {
                trimmed.chars().take(80).collect()
            }
        };
        let nickname_str: String = req
            .nickname
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| s.chars().take(60).collect())
            .unwrap_or_default();
        let role: String = req.role.trim().chars().take(120).collect();
        let now_str = now.to_rfc3339();

        self.run(move |conn| {
            if fetch_member_sync(conn, &group_id, &host.node_id, &now_str)?.is_none() {
                return Err(StoreError::Forbidden("not a member of this group".into()));
            }
            conn.execute(
                "INSERT INTO group_agents
                    (group_id, node_id, agent_id, agent_name, nickname, role, added_by_node_id, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
                 ON CONFLICT(group_id, node_id, agent_id)
                 DO UPDATE SET agent_name = excluded.agent_name,
                               nickname = CASE WHEN excluded.nickname != '' THEN excluded.nickname ELSE group_agents.nickname END,
                               role = excluded.role",
                params![
                    group_id,
                    host.node_id,
                    agent_id,
                    agent_name,
                    nickname_str,
                    role,
                    host.node_id,
                    now_str
                ],
            )
            .map_err(map_sqlite_err)?;

            conn.query_row(
                "SELECT ga.group_id, ga.node_id, ga.agent_id, ga.agent_name, ga.nickname, ga.role,
                        d.name,
                        CASE WHEN e.expires_at IS NOT NULL AND e.expires_at > ?4 THEN 1 ELSE 0 END AS online,
                        ga.added_by_node_id, ga.created_at
                 FROM group_agents ga
                 JOIN devices d ON d.node_id = ga.node_id
                 LEFT JOIN device_endpoints e ON e.node_id = d.node_id
                 WHERE ga.group_id = ?1 AND ga.node_id = ?2 AND ga.agent_id = ?3",
                params![group_id, host.node_id, agent_id, now_str],
                |r| {
                    let online_i: i64 = r.get(7)?;
                    let nick_raw: String = r.get(4)?;
                    let nickname = if nick_raw.trim().is_empty() {
                        None
                    } else {
                        Some(nick_raw.trim().to_owned())
                    };
                    Ok(GroupAgentView {
                        group_id: r.get(0)?,
                        node_id: r.get(1)?,
                        agent_id: r.get(2)?,
                        agent_name: r.get(3)?,
                        nickname,
                        role: r.get(5)?,
                        device_name: r.get(6)?,
                        online: online_i != 0,
                        added_by_node_id: r.get(8)?,
                        created_at: r.get(9)?,
                    })
                },
            )
            .map_err(map_sqlite_err)
        })
        .await
    }

    pub(super) async fn update_group_agent_impl(
        &self,
        group_id: &str,
        target_node_id: &str,
        agent_id: &str,
        actor_node_id: &str,
        req: &UpdateGroupAgentRequest,
        now: DateTime<Utc>,
    ) -> Result<GroupAgentView, StoreError> {
        let group_id = group_id.to_owned();
        let target_node_id = target_node_id.to_owned();
        let agent_id = agent_id.to_owned();
        let actor_node_id = actor_node_id.to_owned();
        let req = req.clone();
        let now_str = now.to_rfc3339();
        self.run(move |conn| {
            let actor = fetch_member_sync(conn, &group_id, &actor_node_id, &now_str)?
                .ok_or_else(|| StoreError::Forbidden("not a member of this group".into()))?;
            let is_admin = matches!(actor.role, GroupMemberRole::Owner | GroupMemberRole::Admin);
            if !is_admin && actor_node_id != target_node_id {
                return Err(StoreError::Forbidden(
                    "only the owning host or group owner/admin can update an agent".into(),
                ));
            }
            let current: Option<(String, String, String)> = conn
                .query_row(
                    "SELECT agent_name, nickname, role
                     FROM group_agents
                     WHERE group_id = ?1 AND node_id = ?2 AND agent_id = ?3",
                    params![group_id, target_node_id, agent_id],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                )
                .optional()
                .map_err(map_sqlite_err)?;
            let Some((cur_name, cur_nick, cur_role)) = current else {
                return Err(StoreError::NotFound("group agent not found".into()));
            };
            let next_name = match req.agent_name.as_deref() {
                Some(raw) if !raw.trim().is_empty() => raw.trim().chars().take(80).collect(),
                _ => cur_name,
            };
            let next_nick = match req.nickname.as_deref() {
                Some(raw) => raw.trim().chars().take(60).collect(),
                None => cur_nick,
            };
            let next_role = match req.role.as_deref() {
                Some(raw) => raw.trim().chars().take(120).collect(),
                None => cur_role,
            };
            conn.execute(
                "UPDATE group_agents
                 SET agent_name = ?4, nickname = ?5, role = ?6
                 WHERE group_id = ?1 AND node_id = ?2 AND agent_id = ?3",
                params![
                    group_id,
                    target_node_id,
                    agent_id,
                    next_name,
                    next_nick,
                    next_role
                ],
            )
            .map_err(map_sqlite_err)?;
            conn.query_row(
                "SELECT ga.group_id, ga.node_id, ga.agent_id, ga.agent_name, ga.nickname, ga.role,
                        d.name,
                        CASE WHEN e.expires_at IS NOT NULL AND e.expires_at > ?4 THEN 1 ELSE 0 END AS online,
                        ga.added_by_node_id, ga.created_at
                 FROM group_agents ga
                 JOIN devices d ON d.node_id = ga.node_id
                 LEFT JOIN device_endpoints e ON e.node_id = d.node_id
                 WHERE ga.group_id = ?1 AND ga.node_id = ?2 AND ga.agent_id = ?3",
                params![group_id, target_node_id, agent_id, now_str],
                |r| {
                    let online_i: i64 = r.get(7)?;
                    let nick_raw: String = r.get(4)?;
                    let nickname = if nick_raw.trim().is_empty() {
                        None
                    } else {
                        Some(nick_raw.trim().to_owned())
                    };
                    Ok(GroupAgentView {
                        group_id: r.get(0)?,
                        node_id: r.get(1)?,
                        agent_id: r.get(2)?,
                        agent_name: r.get(3)?,
                        nickname,
                        role: r.get(5)?,
                        device_name: r.get(6)?,
                        online: online_i != 0,
                        added_by_node_id: r.get(8)?,
                        created_at: r.get(9)?,
                    })
                },
            )
            .map_err(map_sqlite_err)
        })
        .await
    }

    pub(super) async fn remove_group_agent_impl(
        &self,
        group_id: &str,
        target_node_id: &str,
        agent_id: &str,
        actor_node_id: &str,
        now: DateTime<Utc>,
    ) -> Result<(), StoreError> {
        let group_id = group_id.to_owned();
        let target_node_id = target_node_id.to_owned();
        let agent_id = agent_id.to_owned();
        let actor_node_id = actor_node_id.to_owned();
        let now_str = now.to_rfc3339();
        self.run(move |conn| {
            let actor = fetch_member_sync(conn, &group_id, &actor_node_id, &now_str)?
                .ok_or_else(|| StoreError::Forbidden("not a member of this group".into()))?;
            let is_admin = matches!(actor.role, GroupMemberRole::Owner | GroupMemberRole::Admin);
            if !is_admin && actor_node_id != target_node_id {
                return Err(StoreError::Forbidden(
                    "only the owning host or group owner/admin can remove an agent".into(),
                ));
            }
            let affected = conn
                .execute(
                    "DELETE FROM group_agents WHERE group_id = ?1 AND node_id = ?2 AND agent_id = ?3",
                    params![group_id, target_node_id, agent_id],
                )
                .map_err(map_sqlite_err)?;
            if affected == 0 {
                return Err(StoreError::NotFound("group agent not found".into()));
            }
            Ok(())
        })
        .await
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) async fn insert_group_file_impl(
        &self,
        group_id: &str,
        uploader: &DeviceRecord,
        file_id: &str,
        file_name: &str,
        mime_type: &str,
        size_bytes: u64,
        sha256: &str,
        meta: &Value,
        storage_backend: &str,
        storage_key: &str,
        message_seq: Option<i64>,
        now: DateTime<Utc>,
    ) -> Result<GroupFileView, StoreError> {
        let group_id = group_id.to_owned();
        let uploader = uploader.clone();
        let file_id = file_id.to_owned();
        let file_name = file_name.trim().chars().take(255).collect::<String>();
        let mime_type = if mime_type.trim().is_empty() {
            "application/octet-stream".to_owned()
        } else {
            mime_type.trim().chars().take(128).collect::<String>()
        };
        let sha256 = sha256.to_owned();
        let meta = meta.clone();
        let meta_json = serde_json::to_string(&meta).unwrap_or_else(|_| "{}".into());
        let storage_backend = storage_backend.to_owned();
        let storage_key = storage_key.to_owned();
        let now_str = now.to_rfc3339();
        self.run(move |conn| {
            conn.execute(
                "INSERT INTO group_files (
                    id, group_id, uploader_node_id, uploader_name, file_name, mime_type,
                    size_bytes, sha256, meta_json, storage_backend, storage_key, message_seq, created_at
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
                params![
                    file_id,
                    group_id,
                    uploader.node_id,
                    uploader.name,
                    file_name,
                    mime_type,
                    size_bytes as i64,
                    sha256,
                    meta_json,
                    storage_backend,
                    storage_key,
                    message_seq,
                    now_str,
                ],
            )
            .map_err(map_sqlite_err)?;
            Ok(GroupFileView {
                id: file_id,
                group_id,
                uploader_node_id: uploader.node_id,
                uploader_name: uploader.name,
                file_name,
                mime_type,
                size_bytes,
                sha256,
                meta,
                storage_backend,
                message_seq,
                created_at: now_str,
            })
        })
        .await
    }

    pub(super) async fn list_group_files_impl(
        &self,
        group_id: &str,
        limit: u32,
    ) -> Result<Vec<GroupFileView>, StoreError> {
        let group_id = group_id.to_owned();
        let lim = limit.clamp(1, 500) as i64;
        self.run(move |conn| {
            let mut stmt = conn
                .prepare(
                    "SELECT id, group_id, uploader_node_id, uploader_name, file_name, mime_type,
                            size_bytes, sha256, meta_json, storage_backend, message_seq, created_at
                     FROM group_files
                     WHERE group_id = ?1
                     ORDER BY created_at DESC
                     LIMIT ?2",
                )
                .map_err(map_sqlite_err)?;
            let rows = stmt
                .query_map(params![group_id, lim], |r| {
                    let meta_raw: String = r.get(8)?;
                    let meta: Value = serde_json::from_str(&meta_raw).unwrap_or_else(|_| json!({}));
                    let size_i64: i64 = r.get(6)?;
                    Ok(GroupFileView {
                        id: r.get(0)?,
                        group_id: r.get(1)?,
                        uploader_node_id: r.get(2)?,
                        uploader_name: r.get(3)?,
                        file_name: r.get(4)?,
                        mime_type: r.get(5)?,
                        size_bytes: size_i64.max(0) as u64,
                        sha256: r.get(7)?,
                        meta,
                        storage_backend: r.get(9)?,
                        message_seq: r.get(10)?,
                        created_at: r.get(11)?,
                    })
                })
                .map_err(map_sqlite_err)?;
            let mut out = Vec::new();
            for row in rows {
                out.push(row.map_err(map_sqlite_err)?);
            }
            Ok(out)
        })
        .await
    }

    pub(super) async fn get_group_file_impl(
        &self,
        group_id: &str,
        file_id: &str,
    ) -> Result<Option<(GroupFileView, String)>, StoreError> {
        let group_id = group_id.to_owned();
        let file_id = file_id.to_owned();
        self.run(move |conn| {
            conn.query_row(
                "SELECT id, group_id, uploader_node_id, uploader_name, file_name, mime_type,
                        size_bytes, sha256, meta_json, storage_backend, storage_key, message_seq, created_at
                 FROM group_files
                 WHERE group_id = ?1 AND id = ?2",
                params![group_id, file_id],
                |r| {
                    let meta_raw: String = r.get(8)?;
                    let meta: Value = serde_json::from_str(&meta_raw).unwrap_or_else(|_| json!({}));
                    let size_i64: i64 = r.get(6)?;
                    let storage_key: String = r.get(10)?;
                    Ok((
                        GroupFileView {
                            id: r.get(0)?,
                            group_id: r.get(1)?,
                            uploader_node_id: r.get(2)?,
                            uploader_name: r.get(3)?,
                            file_name: r.get(4)?,
                            mime_type: r.get(5)?,
                            size_bytes: size_i64.max(0) as u64,
                            sha256: r.get(7)?,
                            meta,
                            storage_backend: r.get(9)?,
                            message_seq: r.get(11)?,
                            created_at: r.get(12)?,
                        },
                        storage_key,
                    ))
                },
            )
            .optional()
            .map_err(map_sqlite_err)
        })
        .await
    }

    pub(super) async fn delete_group_file_impl(
        &self,
        group_id: &str,
        file_id: &str,
        actor_node_id: &str,
        now: DateTime<Utc>,
    ) -> Result<(GroupFileView, String), StoreError> {
        let group_id = group_id.to_owned();
        let file_id = file_id.to_owned();
        let actor_node_id = actor_node_id.to_owned();
        let now_str = now.to_rfc3339();
        self.run(move |conn| {
            let actor = fetch_member_sync(conn, &group_id, &actor_node_id, &now_str)?
                .ok_or_else(|| StoreError::Forbidden("not a member of this group".into()))?;
            let found: Option<(GroupFileView, String)> = conn
                .query_row(
                    "SELECT id, group_id, uploader_node_id, uploader_name, file_name, mime_type,
                            size_bytes, sha256, meta_json, storage_backend, storage_key, message_seq, created_at
                     FROM group_files
                     WHERE group_id = ?1 AND id = ?2",
                    params![group_id, file_id],
                    |r| {
                        let meta_raw: String = r.get(8)?;
                        let meta: Value =
                            serde_json::from_str(&meta_raw).unwrap_or_else(|_| json!({}));
                        let size_i64: i64 = r.get(6)?;
                        let storage_key: String = r.get(10)?;
                        Ok((
                            GroupFileView {
                                id: r.get(0)?,
                                group_id: r.get(1)?,
                                uploader_node_id: r.get(2)?,
                                uploader_name: r.get(3)?,
                                file_name: r.get(4)?,
                                mime_type: r.get(5)?,
                                size_bytes: size_i64.max(0) as u64,
                                sha256: r.get(7)?,
                                meta,
                                storage_backend: r.get(9)?,
                                message_seq: r.get(11)?,
                                created_at: r.get(12)?,
                            },
                            storage_key,
                        ))
                    },
                )
                .optional()
                .map_err(map_sqlite_err)?;
            let (view, storage_key) =
                found.ok_or_else(|| StoreError::NotFound("group file not found".into()))?;
            let is_admin = matches!(actor.role, GroupMemberRole::Owner | GroupMemberRole::Admin);
            if !is_admin && view.uploader_node_id != actor_node_id {
                return Err(StoreError::Forbidden(
                    "only the uploader or group owner/admin can delete this file".into(),
                ));
            }
            conn.execute(
                "DELETE FROM group_files WHERE group_id = ?1 AND id = ?2",
                params![group_id, file_id],
            )
            .map_err(map_sqlite_err)?;
            Ok((view, storage_key))
        })
        .await
    }
}

/// After a device is legitimately admitted into a group (auto-approved or owner/admin approved),
/// remove any **offline** stale member in the same group that shares the exact same hardware
/// `machine_id` (same physical host after uninstall/reinstall).
///
/// Security guards:
/// - Never kicks an **online** device (`device_endpoints.expires_at > now`).
/// - Never displaces the group `owner` unless the new device belongs to the SAME `account_id`.
fn replace_stale_same_machine_members_tx(
    conn: &Connection,
    group_id: &str,
    new_node_id: &str,
    now_str: &str,
) -> Result<usize, StoreError> {
    let new_info: Option<(String, Option<String>, String)> = conn
        .query_row(
            "SELECT d.account_id, d.machine_id, a.auth_kind
             FROM devices d
             JOIN accounts a ON a.id = d.account_id
             WHERE d.node_id = ?1",
            params![new_node_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()
        .map_err(map_sqlite_err)?;
    let Some((new_account_id, Some(machine_id), new_auth_kind)) = new_info else {
        return Ok(0);
    };
    // Security guard (HIGH-4): `machine_id` is client-supplied and unauthenticated for anonymous
    // `device_key` devices. Only deduplicate offline members belonging to the EXACT SAME
    // authenticated password account.
    if new_auth_kind != "password" {
        return Ok(0);
    }
    let mid = machine_id.trim();
    if mid.is_empty() {
        return Ok(0);
    }

    let mut stmt = conn
        .prepare(
            "SELECT gm.node_id, d.account_id, gm.role
             FROM group_members gm
             JOIN devices d ON d.node_id = gm.node_id
             LEFT JOIN device_endpoints e ON e.node_id = d.node_id
             WHERE gm.group_id = ?1
               AND gm.node_id != ?2
               AND d.account_id = ?3
               AND d.machine_id = ?4
               AND (e.expires_at IS NULL OR e.expires_at <= ?5)",
        )
        .map_err(map_sqlite_err)?;
    let candidates: Vec<(String, String, String)> = stmt
        .query_map(
            params![group_id, new_node_id, new_account_id, mid, now_str],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .map_err(map_sqlite_err)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(map_sqlite_err)?;
    drop(stmt);

    let mut replaced = 0usize;
    for (old_node_id, old_account_id, old_role) in candidates {
        if old_account_id != new_account_id {
            continue;
        }
        if old_role == "owner" {
            conn.execute(
                "UPDATE group_members SET role = 'owner' WHERE group_id = ?1 AND node_id = ?2",
                params![group_id, new_node_id],
            )
            .map_err(map_sqlite_err)?;
            conn.execute(
                "UPDATE groups SET owner_node_id = ?2, updated_at = ?3
                 WHERE id = ?1 AND owner_node_id = ?4",
                params![group_id, new_node_id, now_str, old_node_id],
            )
            .map_err(map_sqlite_err)?;
        }
        conn.execute(
            "DELETE FROM group_agents WHERE group_id = ?1 AND node_id = ?2",
            params![group_id, old_node_id],
        )
        .map_err(map_sqlite_err)?;
        let deleted = conn
            .execute(
                "DELETE FROM group_members WHERE group_id = ?1 AND node_id = ?2",
                params![group_id, old_node_id],
            )
            .map_err(map_sqlite_err)?;
        if deleted > 0 {
            replaced += deleted;
        }
    }
    Ok(replaced)
}
