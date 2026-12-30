use std::collections::HashMap;
use std::net::SocketAddr;

use astmora_mesh::proto::{
    seal_for_node, unseal_for_node, AdminCreateMeshGroupRequest, ControlInviteKind,
    ControlInviteView, ControlInvitesResponse, ControlSessionView, CreateMeshGroupInviteRequest,
    CreateMeshGroupRequest, MeshGroupInviteView, MeshGroupMemberView, MeshGroupRole,
    MeshGroupView, PublishRelayRequest, RelayEndpointView, RelayScope, UpdateMeshGroupRequest,
};
use chrono::{DateTime, Duration, Utc};
use iroh_base::{EndpointId, SecretKey};
use rand::RngCore;
use rusqlite::{params, Connection, OptionalExtension, Transaction};
use uuid::Uuid;

use crate::auth::sha256_hex;

use super::{
    sqlite::{
        map_sqlite_err, parse_dt, parse_endpoint_addrs_json, parse_endpoint_relay_url,
        read_device_row, SqliteHubStore,
    },
    DeviceEndpointRecord, DeviceRecord, NodeWithStatus, StoreError,
};

pub(super) const MESH_GROUPS_SCHEMA_SQL: &str = r#"
CREATE TABLE IF NOT EXISTS mesh_groups (
    id                 TEXT PRIMARY KEY,
    name               TEXT NOT NULL,
    description        TEXT NOT NULL DEFAULT '',
    is_account_default INTEGER NOT NULL DEFAULT 0,
    owner_node_id      TEXT REFERENCES devices(node_id),
    owner_account_id   TEXT REFERENCES accounts(id),
    created_at         TEXT NOT NULL,
    updated_at         TEXT NOT NULL,
    dissolved_at       TEXT
);
CREATE INDEX IF NOT EXISTS idx_mesh_groups_owner_account
    ON mesh_groups(owner_account_id, is_account_default);

CREATE TABLE IF NOT EXISTS mesh_group_members (
    group_id             TEXT NOT NULL REFERENCES mesh_groups(id) ON DELETE CASCADE,
    node_id              TEXT NOT NULL REFERENCES devices(node_id) ON DELETE CASCADE,
    role                 TEXT NOT NULL DEFAULT 'member',
    joined_at            TEXT NOT NULL,
    joined_via_invite_id TEXT,
    PRIMARY KEY (group_id, node_id)
);
CREATE INDEX IF NOT EXISTS idx_mesh_group_members_node
    ON mesh_group_members(node_id);

CREATE TABLE IF NOT EXISTS mesh_group_invites (
    id                 TEXT PRIMARY KEY,
    group_id           TEXT NOT NULL REFERENCES mesh_groups(id) ON DELETE CASCADE,
    code_hash          TEXT NOT NULL UNIQUE,
    code_sealed        TEXT,
    code_hub_sealed    TEXT,
    created_by_node_id TEXT REFERENCES devices(node_id) ON DELETE CASCADE,
    max_uses           INTEGER,
    used_count         INTEGER NOT NULL DEFAULT 0,
    expires_at         TEXT,
    revoked_at         TEXT,
    created_at         TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_mesh_group_invites_group
    ON mesh_group_invites(group_id, created_at DESC);

CREATE TABLE IF NOT EXISTS control_invites (
    id           TEXT PRIMARY KEY,
    host_node_id TEXT NOT NULL REFERENCES devices(node_id) ON DELETE CASCADE,
    kind         TEXT NOT NULL,
    code_hash    TEXT NOT NULL UNIQUE,
    code_sealed  TEXT,
    version      INTEGER NOT NULL DEFAULT 1,
    enabled      INTEGER NOT NULL DEFAULT 1,
    used_count   INTEGER NOT NULL DEFAULT 0,
    last_used_at TEXT,
    created_at   TEXT NOT NULL,
    revoked_at   TEXT
);
CREATE INDEX IF NOT EXISTS idx_control_invites_host_kind
    ON control_invites(host_node_id, kind, revoked_at);

CREATE TABLE IF NOT EXISTS control_sessions (
    id                 TEXT PRIMARY KEY,
    host_node_id       TEXT NOT NULL REFERENCES devices(node_id) ON DELETE CASCADE,
    controller_node_id TEXT NOT NULL REFERENCES devices(node_id) ON DELETE CASCADE,
    controller_name    TEXT NOT NULL DEFAULT '',
    invite_id          TEXT NOT NULL REFERENCES control_invites(id) ON DELETE CASCADE,
    invite_kind        TEXT NOT NULL,
    invite_version     INTEGER NOT NULL DEFAULT 1,
    status             TEXT NOT NULL DEFAULT 'active',
    created_at         TEXT NOT NULL,
    expires_at         TEXT NOT NULL,
    closed_at          TEXT
);
CREATE INDEX IF NOT EXISTS idx_control_sessions_host_status
    ON control_sessions(host_node_id, status);
CREATE INDEX IF NOT EXISTS idx_control_sessions_invite
    ON control_sessions(invite_id, status);

CREATE TABLE IF NOT EXISTS relay_nodes (
    node_id           TEXT PRIMARY KEY REFERENCES devices(node_id) ON DELETE CASCADE,
    relay_url         TEXT NOT NULL,
    quic_port         INTEGER,
    quic_cert_der_b64 TEXT,
    scope             TEXT NOT NULL DEFAULT 'group',
    region            TEXT NOT NULL DEFAULT '',
    updated_at        TEXT NOT NULL,
    expires_at        TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_relay_nodes_scope_expires
    ON relay_nodes(scope, expires_at);
"#;

/// Human-friendly Base32 alphabet (omits 0/O/1/I/L to prevent manual transcription errors).
const CODE_ALPHABET: &[u8] = b"23456789ABCDEFGHJKLMNPQRSTUVWXYZ";

fn random_base32_chars(count: usize) -> String {
    let mut raw = vec![0u8; count];
    rand::rngs::OsRng.fill_bytes(&mut raw);
    raw.into_iter()
        .map(|b| CODE_ALPHABET[(b as usize) % CODE_ALPHABET.len()] as char)
        .collect()
}

pub(crate) fn generate_mesh_group_code() -> String {
    let chars = random_base32_chars(12);
    format!("MG-{}-{}-{}", &chars[0..4], &chars[4..8], &chars[8..12])
}

pub(crate) fn generate_control_code(kind: ControlInviteKind) -> String {
    match kind {
        ControlInviteKind::OneTime => {
            let chars = random_base32_chars(9);
            format!("RC1-{}-{}-{}", &chars[0..3], &chars[3..6], &chars[6..9])
        }
        ControlInviteKind::Permanent => {
            let chars = random_base32_chars(12);
            format!("RCP-{}-{}-{}", &chars[0..4], &chars[4..8], &chars[8..12])
        }
    }
}

pub(crate) fn normalize_invite_code(raw: &str) -> String {
    raw.trim().to_ascii_uppercase()
}

pub(crate) fn validate_custom_mesh_group_code(raw: &str) -> Result<String, StoreError> {
    let normalized = normalize_invite_code(raw);
    if !normalized.starts_with("MG-") {
        return Err(StoreError::InvalidInput(
            "custom fixed mesh group invite code must start with 'MG-'".into(),
        ));
    }
    if normalized.len() < 8 || normalized.len() > 64 {
        return Err(StoreError::InvalidInput(
            "custom fixed mesh group invite code length must be 8..=64 characters".into(),
        ));
    }
    if !normalized
        .bytes()
        .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'-' || b == b'_')
    {
        return Err(StoreError::InvalidInput(
            "custom fixed mesh group invite code may only contain A-Z, 0-9, '-' and '_'".into(),
        ));
    }
    Ok(normalized)
}

fn seal_code_for_node_id(node_id: &str, aad: &str, code: &str) -> Option<String> {
    let ep: EndpointId = node_id.trim().parse().ok()?;
    seal_for_node(&ep, aad.as_bytes(), code.as_bytes()).ok()
}

fn seal_code_for_hub(hub_sk: Option<&SecretKey>, aad: &str, code: &str) -> Option<String> {
    let sk = hub_sk?;
    seal_for_node(&sk.public(), aad.as_bytes(), code.as_bytes()).ok()
}

fn unseal_code_for_hub(
    hub_sk: Option<&SecretKey>,
    aad: &str,
    sealed: Option<&str>,
) -> Option<String> {
    let sk = hub_sk?;
    let sealed = sealed?;
    let plain = unseal_for_node(sk, aad.as_bytes(), sealed).ok()?;
    String::from_utf8(plain).ok()
}

#[derive(Clone, Debug)]
pub struct RedeemControlInviteStoreResult {
    pub session: ControlSessionView,
    pub host_device: DeviceRecord,
    pub host_endpoint: DeviceEndpointRecord,
    pub invite_id: String,
    pub invite_kind: ControlInviteKind,
    pub invite_version: i64,
    /// When `invite_kind == OneTime`, carries the freshly auto-rotated replacement version.
    pub rotated_new_version: Option<i64>,
}

#[derive(Clone, Debug)]
pub struct RefreshControlInviteStoreResult {
    pub invite: ControlInviteView,
    /// Active sessions revoked when a permanent invite is manually refreshed (or disabled).
    pub revoked_sessions: Vec<(String, String)>, // (session_id, controller_node_id)
}

fn account_auth_kind_sync(conn: &Connection, account_id: &str) -> Result<Option<(String, String)>, StoreError> {
    conn.query_row(
        "SELECT handle, auth_kind FROM accounts WHERE id = ?1",
        params![account_id],
        |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)),
    )
    .optional()
    .map_err(map_sqlite_err)
}

/// Ensures that a registered password account (`auth_kind = 'password'`) has an active
/// dedicated personal mesh group (`is_account_default = 1`), an active fixed `MG-...` invite code,
/// and that all active unrevoked devices under that account are members of it.
pub(super) fn ensure_account_default_mesh_group_sync(
    tx: &Transaction<'_>,
    account_id: &str,
    node_id: Option<&str>,
    now_str: &str,
    hub_sk: Option<&SecretKey>,
) -> Result<Option<String>, StoreError> {
    let Some((handle, auth_kind)) = account_auth_kind_sync(tx, account_id)? else {
        return Ok(None);
    };
    if auth_kind != "password" {
        return Ok(None);
    }

    let existing: Option<(String, Option<String>)> = tx
        .query_row(
            "SELECT id, owner_node_id FROM mesh_groups
             WHERE owner_account_id = ?1 AND is_account_default = 1 AND dissolved_at IS NULL
             ORDER BY created_at ASC LIMIT 1",
            params![account_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()
        .map_err(map_sqlite_err)?;

    let group_id = if let Some((id, existing_owner_node)) = existing {
        if existing_owner_node.is_none() {
            if let Some(nid) = node_id {
                tx.execute(
                    "UPDATE mesh_groups SET owner_node_id = ?2, updated_at = ?3 WHERE id = ?1",
                    params![id, nid, now_str],
                )
                .map_err(map_sqlite_err)?;
            }
        }
        id
    } else {
        let id = format!("mg_{}", &Uuid::new_v4().simple().to_string()[..16]);
        let name = format!("我的设备（@{handle}）");
        tx.execute(
            "INSERT INTO mesh_groups
                (id, name, description, is_account_default, owner_node_id, owner_account_id, created_at, updated_at, dissolved_at)
             VALUES (?1, ?2, ?3, 1, ?4, ?5, ?6, ?6, NULL)",
            params![
                id,
                name,
                "注册账号专属组网分组：同账号设备自动加入，其他设备/服务器可通过固定邀请码加入",
                node_id,
                account_id,
                now_str,
            ],
        )
        .map_err(map_sqlite_err)?;
        id
    };

    // Enroll all active devices owned by this account into the account mesh group.
    tx.execute(
        "INSERT OR IGNORE INTO mesh_group_members (group_id, node_id, role, joined_at, joined_via_invite_id)
         SELECT ?1, d.node_id,
                CASE WHEN d.node_id = (SELECT owner_node_id FROM mesh_groups WHERE id = ?1) THEN 'owner' ELSE 'admin' END,
                ?2, NULL
         FROM devices d
         WHERE d.account_id = ?3 AND d.revoked_at IS NULL",
        params![group_id, now_str, account_id],
    )
    .map_err(map_sqlite_err)?;

    // Ensure the account's dedicated mesh group always has an active fixed reusable MG-... invite code.
    let has_active_invite: Option<i64> = tx
        .query_row(
            "SELECT 1 FROM mesh_group_invites
             WHERE group_id = ?1
               AND revoked_at IS NULL
               AND (expires_at IS NULL OR expires_at > ?2)
               AND (max_uses IS NULL OR used_count < max_uses)
             LIMIT 1",
            params![group_id, now_str],
            |r| r.get(0),
        )
        .optional()
        .map_err(map_sqlite_err)?;
    if has_active_invite.is_none() {
        let code = generate_mesh_group_code();
        let code_hash = sha256_hex(&code);
        let aad = format!("mesh_group_invite:{group_id}");
        let code_sealed = node_id.and_then(|nid| seal_code_for_node_id(nid, &aad, &code));
        let code_hub_sealed = seal_code_for_hub(hub_sk, &aad, &code);
        let invite_id = format!("mgi_{}", &Uuid::new_v4().simple().to_string()[..16]);
        tx.execute(
            "INSERT INTO mesh_group_invites
                (id, group_id, code_hash, code_sealed, code_hub_sealed, created_by_node_id,
                 max_uses, used_count, expires_at, revoked_at, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, NULL, 0, NULL, NULL, ?7)",
            params![
                invite_id,
                group_id,
                code_hash,
                code_sealed,
                code_hub_sealed,
                node_id,
                now_str,
            ],
        )
        .map_err(map_sqlite_err)?;
    }

    Ok(Some(group_id))
}

fn fetch_mesh_group_members_sync(
    conn: &Connection,
    group_id: &str,
    now_str: &str,
) -> Result<Vec<MeshGroupMemberView>, StoreError> {
    let mut stmt = conn
        .prepare(
            "SELECT m.group_id, m.node_id, d.account_id, d.name, d.os, d.arch, m.role,
                    CASE WHEN e.expires_at IS NOT NULL AND e.expires_at > ?2 THEN 1 ELSE 0 END AS is_online,
                    m.joined_at, d.last_seen_at, d.mesh_ip, e.direct_addrs_json, e.relay_url
             FROM mesh_group_members m
             JOIN devices d ON d.node_id = m.node_id
             LEFT JOIN device_endpoints e ON e.node_id = d.node_id
             WHERE m.group_id = ?1 AND d.revoked_at IS NULL
             ORDER BY
               CASE m.role WHEN 'owner' THEN 0 WHEN 'admin' THEN 1 ELSE 2 END ASC,
               m.joined_at ASC",
        )
        .map_err(map_sqlite_err)?;
    let rows = stmt
        .query_map(params![group_id, now_str], |r| {
            let role_s: String = r.get(6)?;
            let online = r.get::<_, i64>(7)? != 0;
            let mesh_ip: Option<String> = r.get(10)?;
            let direct_addrs = parse_endpoint_addrs_json(r.get(11)?, online);
            let relay_url = parse_endpoint_relay_url(r.get(12)?, online);
            Ok(MeshGroupMemberView {
                group_id: r.get(0)?,
                node_id: r.get(1)?,
                account_id: r.get(2)?,
                device_name: r.get(3)?,
                mesh_ip,
                direct_addrs,
                relay_url,
                os: r.get(4)?,
                arch: r.get(5)?,
                role: MeshGroupRole::from_str_lossy(&role_s),
                online,
                joined_at: r.get(8)?,
                last_seen_at: r.get(9)?,
            })
        })
        .map_err(map_sqlite_err)?;
    let mut out = Vec::new();
    for row in rows {
        out.push(row.map_err(map_sqlite_err)?);
    }
    Ok(out)
}

fn fetch_active_mesh_group_invite_sync(
    conn: &Connection,
    group_id: &str,
    requester_node_id: Option<&str>,
    now_str: &str,
    hub_sk: Option<&SecretKey>,
) -> Result<Option<MeshGroupInviteView>, StoreError> {
    let row = conn
        .query_row(
            "SELECT id, group_id, code_sealed, code_hub_sealed, created_by_node_id, max_uses,
                    used_count, expires_at, created_at, revoked_at
             FROM mesh_group_invites
             WHERE group_id = ?1
               AND revoked_at IS NULL
               AND (expires_at IS NULL OR expires_at > ?2)
               AND (max_uses IS NULL OR used_count < max_uses)
             ORDER BY created_at DESC
             LIMIT 1",
            params![group_id, now_str],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, Option<String>>(2)?,
                    r.get::<_, Option<String>>(3)?,
                    r.get::<_, Option<String>>(4)?,
                    r.get::<_, Option<i64>>(5)?,
                    r.get::<_, i64>(6)?,
                    r.get::<_, Option<String>>(7)?,
                    r.get::<_, String>(8)?,
                    r.get::<_, Option<String>>(9)?,
                ))
            },
        )
        .optional()
        .map_err(map_sqlite_err)?;
    Ok(row.map(
        |(
            id,
            gid,
            sealed,
            hub_sealed,
            created_by,
            max_uses,
            used_count,
            expires_at,
            created_at,
            revoked_at,
        )| {
            // Only expose code_sealed to the node whose public key it was sealed for.
            let code_sealed = match (requester_node_id, created_by.as_deref()) {
                (Some(req_id), Some(cb)) if req_id == cb => sealed,
                _ => None,
            };
            // Unseal Hub-sealed copy so ANY authenticated owner/admin device of the account
            // sees the same fixed MG-... invite code without storing plaintext in SQLite.
            let aad = format!("mesh_group_invite:{gid}");
            let code = unseal_code_for_hub(hub_sk, &aad, hub_sealed.as_deref());
            MeshGroupInviteView {
                id,
                group_id: gid,
                code,
                code_sealed,
                max_uses,
                used_count,
                expires_at,
                created_at,
                revoked_at,
            }
        },
    ))
}

fn fetch_mesh_group_view_sync(
    conn: &Connection,
    group_id: &str,
    requester_node_id: Option<&str>,
    requester_account_id: Option<&str>,
    now_str: &str,
    hub_sk: Option<&SecretKey>,
    include_invite: bool,
) -> Result<Option<MeshGroupView>, StoreError> {
    let row = conn
        .query_row(
            "SELECT id, name, description, is_account_default, owner_node_id, owner_account_id,
                    created_at, updated_at
             FROM mesh_groups
             WHERE id = ?1 AND dissolved_at IS NULL",
            params![group_id],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, i64>(3)? != 0,
                    r.get::<_, Option<String>>(4)?,
                    r.get::<_, Option<String>>(5)?,
                    r.get::<_, String>(6)?,
                    r.get::<_, String>(7)?,
                ))
            },
        )
        .optional()
        .map_err(map_sqlite_err)?;

    let Some((
        id,
        name,
        description,
        is_account_default,
        owner_node_id_opt,
        owner_account_id_opt,
        created_at,
        updated_at,
    )) = row
    else {
        return Ok(None);
    };
    let owner_node_id = owner_node_id_opt.unwrap_or_default();
    let owner_account_id = owner_account_id_opt.unwrap_or_default();

    let members = fetch_mesh_group_members_sync(conn, &id, now_str)?;
    let member_count = members.len() as u64;
    let online_count = members.iter().filter(|m| m.online).count() as u64;

    let is_account_owner = is_account_default
        && !owner_account_id.is_empty()
        && requester_account_id.is_some_and(|acc| acc == owner_account_id);
    let my_role = if is_account_owner {
        MeshGroupRole::Owner
    } else {
        requester_node_id
            .and_then(|nid| members.iter().find(|m| m.node_id == nid).map(|m| m.role))
            .unwrap_or(MeshGroupRole::Member)
    };

    let can_view_invite = include_invite
        || is_account_owner
        || matches!(my_role, MeshGroupRole::Owner | MeshGroupRole::Admin);
    let active_invite = if can_view_invite {
        fetch_active_mesh_group_invite_sync(conn, &id, requester_node_id, now_str, hub_sk)?
    } else {
        None
    };

    Ok(Some(MeshGroupView {
        id,
        name,
        description,
        is_account_default,
        owner_node_id,
        owner_account_id,
        my_role,
        member_count,
        online_count,
        members,
        active_invite,
        created_at,
        updated_at,
    }))
}

fn is_mesh_group_manager_sync(
    conn: &Connection,
    group_id: &str,
    actor: &DeviceRecord,
) -> Result<(bool, bool, bool), StoreError> {
    // Returns (is_owner_or_account_owner, is_admin_or_higher, is_account_default)
    let grp = conn
        .query_row(
            "SELECT owner_node_id, owner_account_id, is_account_default
             FROM mesh_groups WHERE id = ?1 AND dissolved_at IS NULL",
            params![group_id],
            |r| {
                Ok((
                    r.get::<_, Option<String>>(0)?,
                    r.get::<_, Option<String>>(1)?,
                    r.get::<_, i64>(2)? != 0,
                ))
            },
        )
        .optional()
        .map_err(map_sqlite_err)?
        .ok_or_else(|| StoreError::NotFound("mesh group not found".into()))?;
    let (owner_node_id, owner_account_id, is_account_default) = grp;

    let role: Option<String> = conn
        .query_row(
            "SELECT role FROM mesh_group_members WHERE group_id = ?1 AND node_id = ?2",
            params![group_id, actor.node_id],
            |r| r.get(0),
        )
        .optional()
        .map_err(map_sqlite_err)?;

    let actor_is_password_account_owner = match owner_account_id.as_deref() {
        Some(acc_id) if !acc_id.is_empty() && actor.account_id == acc_id => {
            account_auth_kind_sync(conn, acc_id)?
                .is_some_and(|(_, kind)| kind == "password")
        }
        _ => false,
    };

    // For account-owned groups (`is_account_default`), ownership strictly follows the
    // registered password account rather than any single device (prevents stale access after unbind).
    let is_owner = if is_account_default {
        actor_is_password_account_owner
    } else {
        owner_node_id.as_deref() == Some(actor.node_id.as_str())
            || role.as_deref() == Some("owner")
            || actor_is_password_account_owner
    };
    let is_admin = is_owner || role.as_deref() == Some("admin");
    Ok((is_owner, is_admin, is_account_default))
}

fn list_active_mesh_group_member_ids_sync(
    conn: &Connection,
    group_id: &str,
) -> Result<Vec<String>, StoreError> {
    let mut stmt = conn
        .prepare(
            "SELECT m.node_id
             FROM mesh_group_members m
             JOIN devices d ON d.node_id = m.node_id
             WHERE m.group_id = ?1 AND d.revoked_at IS NULL",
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
}

fn read_control_invite_row(
    r: &rusqlite::Row<'_>,
) -> Result<ControlInviteView, rusqlite::Error> {
    let kind_s: String = r.get(2)?;
    let enabled_i: i64 = r.get(5)?;
    Ok(ControlInviteView {
        id: r.get(0)?,
        host_node_id: r.get(1)?,
        kind: ControlInviteKind::from_str_strict(&kind_s).unwrap_or(ControlInviteKind::OneTime),
        code: None,
        code_sealed: r.get(3)?,
        version: r.get(4)?,
        enabled: enabled_i != 0,
        used_count: r.get(6)?,
        last_used_at: r.get(7)?,
        created_at: r.get(8)?,
    })
}

fn read_control_session_row(
    r: &rusqlite::Row<'_>,
) -> Result<ControlSessionView, rusqlite::Error> {
    let kind_s: String = r.get(4)?;
    Ok(ControlSessionView {
        session_id: r.get(0)?,
        host_node_id: r.get(1)?,
        controller_node_id: r.get(2)?,
        controller_name: r.get(3)?,
        invite_kind: ControlInviteKind::from_str_strict(&kind_s)
            .unwrap_or(ControlInviteKind::OneTime),
        invite_version: r.get(5)?,
        status: r.get(6)?,
        created_at: r.get(7)?,
        expires_at: r.get(8)?,
    })
}

impl SqliteHubStore {
    pub(super) async fn unbind_device_from_account_impl(
        &self,
        node_id: &str,
    ) -> Result<(DeviceRecord, Vec<String>), StoreError> {
        let node_id = node_id.to_owned();
        self.run(move |conn| {
            let now_str = Utc::now().to_rfc3339();
            let tx = conn.transaction().map_err(map_sqlite_err)?;

            let dev = tx
                .query_row(
                    "SELECT node_id, account_id, name, legacy_device_id, os, arch, app_version,
                            capabilities_json, revoked_at, created_at, last_seen_at, machine_id,
                            mesh_ip, mesh_domain
                     FROM devices WHERE node_id = ?1",
                    params![node_id],
                    read_device_row,
                )
                .optional()
                .map_err(map_sqlite_err)?
                .ok_or_else(|| StoreError::NotFound("device not found".into()))?;

            if dev.revoked_at.is_some() {
                return Err(StoreError::Forbidden("device is revoked".into()));
            }

            let old_account_id = dev.account_id.clone();
            let is_anon = account_auth_kind_sync(&tx, &old_account_id)?
                .is_some_and(|(_, kind)| kind == "device_key");
            if is_anon {
                tx.commit().map_err(map_sqlite_err)?;
                return Ok((dev, Vec::new()));
            }

            // Collect peer nodes in the old account so Hub can notify them to drop QUIC sessions.
            let mut stmt = tx
                .prepare(
                    "SELECT node_id FROM devices
                     WHERE account_id = ?1 AND node_id != ?2 AND revoked_at IS NULL",
                )
                .map_err(map_sqlite_err)?;
            let peer_ids: Vec<String> = stmt
                .query_map(params![old_account_id, node_id], |r| r.get(0))
                .map_err(map_sqlite_err)?
                .collect::<Result<Vec<_>, _>>()
                .map_err(map_sqlite_err)?;
            drop(stmt);

            // Create fresh isolated anonymous account for this device.
            let new_owner_id = format!("own_{}", &Uuid::new_v4().simple().to_string()[..16]);
            let prefix = &node_id[..node_id.len().min(10)];
            let anon_handle = format!(
                "anon_{prefix}_{}",
                &Uuid::new_v4().simple().to_string()[..6]
            );
            tx.execute(
                "INSERT INTO accounts (id, handle, password_hash, auth_kind, created_at, disabled_at)
                 VALUES (?1, ?2, '!anonymous', 'device_key', ?3, NULL)",
                params![new_owner_id, anon_handle, now_str],
            )
            .map_err(map_sqlite_err)?;

            // Remove from old account's default personal mesh group(s).
            tx.execute(
                "DELETE FROM mesh_group_members
                 WHERE node_id = ?1
                   AND group_id IN (
                       SELECT id FROM mesh_groups
                       WHERE owner_account_id = ?2 AND is_account_default = 1
                   )",
                params![node_id, old_account_id],
            )
            .map_err(map_sqlite_err)?;

            // Rotate owner_node_id away from the unbinding device so it never holds stale ownership.
            let next_owner: Option<String> = tx
                .query_row(
                    "SELECT node_id FROM devices
                     WHERE account_id = ?1 AND node_id != ?2 AND revoked_at IS NULL
                     ORDER BY created_at ASC LIMIT 1",
                    params![old_account_id, node_id],
                    |r| r.get(0),
                )
                .optional()
                .map_err(map_sqlite_err)?;
            tx.execute(
                "UPDATE mesh_groups
                 SET owner_node_id = ?3, updated_at = ?4
                 WHERE owner_account_id = ?2 AND is_account_default = 1 AND owner_node_id = ?1",
                params![node_id, old_account_id, next_owner, now_str],
            )
            .map_err(map_sqlite_err)?;
            if let Some(ref new_owner_nid) = next_owner {
                tx.execute(
                    "UPDATE mesh_group_members
                     SET role = 'owner'
                     WHERE node_id = ?1
                       AND group_id IN (
                           SELECT id FROM mesh_groups
                           WHERE owner_account_id = ?2 AND is_account_default = 1
                       )",
                    params![new_owner_nid, old_account_id],
                )
                .map_err(map_sqlite_err)?;
            }

            // Mirror cleanup for the old account's built-in E2EE mesh-all chat group so an
            // unbound device immediately loses membership, agents, and peer visibility.
            tx.execute(
                "DELETE FROM group_agents
                 WHERE node_id = ?1
                   AND group_id IN (
                       SELECT id FROM groups
                       WHERE owner_account_id = ?2 AND is_account_mesh_all = 1
                   )",
                params![node_id, old_account_id],
            )
            .map_err(map_sqlite_err)?;
            tx.execute(
                "DELETE FROM group_members
                 WHERE node_id = ?1
                   AND group_id IN (
                       SELECT id FROM groups
                       WHERE owner_account_id = ?2 AND is_account_mesh_all = 1
                   )",
                params![node_id, old_account_id],
            )
            .map_err(map_sqlite_err)?;
            if let Some(ref new_owner_nid) = next_owner {
                tx.execute(
                    "UPDATE groups
                     SET owner_node_id = ?3, updated_at = ?4
                     WHERE owner_account_id = ?2 AND is_account_mesh_all = 1 AND owner_node_id = ?1",
                    params![node_id, old_account_id, new_owner_nid, now_str],
                )
                .map_err(map_sqlite_err)?;
                tx.execute(
                    "UPDATE group_members
                     SET role = 'owner'
                     WHERE node_id = ?1
                       AND group_id IN (
                           SELECT id FROM groups
                           WHERE owner_account_id = ?2 AND is_account_mesh_all = 1
                       )",
                    params![new_owner_nid, old_account_id],
                )
                .map_err(map_sqlite_err)?;
            } else {
                let mut empty_stmt = tx
                    .prepare(
                        "SELECT id FROM groups
                         WHERE owner_account_id = ?1 AND is_account_mesh_all = 1 AND owner_node_id = ?2",
                    )
                    .map_err(map_sqlite_err)?;
                let empty_gids: Vec<String> = empty_stmt
                    .query_map(params![old_account_id, node_id], |r| r.get(0))
                    .map_err(map_sqlite_err)?
                    .collect::<Result<Vec<_>, _>>()
                    .map_err(map_sqlite_err)?;
                drop(empty_stmt);
                for gid in empty_gids {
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
                        tx.execute(sql, params![gid]).map_err(map_sqlite_err)?;
                    }
                }
            }

            // Re-point device to its fresh anonymous account.
            tx.execute(
                "UPDATE devices SET account_id = ?2, last_seen_at = ?3 WHERE node_id = ?1",
                params![node_id, new_owner_id, now_str],
            )
            .map_err(map_sqlite_err)?;

            let detail = serde_json::json!({
                "previous_account_id": old_account_id,
                "new_account_id": new_owner_id,
            });
            let _ = tx.execute(
                "INSERT INTO audit_logs (actor_node_id, action, target, detail_json, created_at)
                 VALUES (?1, 'device.unbind', ?1, ?2, ?3)",
                params![node_id, detail.to_string(), now_str],
            );

            let updated = tx
                .query_row(
                    "SELECT node_id, account_id, name, legacy_device_id, os, arch, app_version,
                            capabilities_json, revoked_at, created_at, last_seen_at, machine_id,
                            mesh_ip, mesh_domain
                     FROM devices WHERE node_id = ?1",
                    params![node_id],
                    read_device_row,
                )
                .map_err(map_sqlite_err)?;
            tx.commit().map_err(map_sqlite_err)?;
            Ok((updated, peer_ids))
        })
        .await
    }

    pub(super) async fn shares_active_mesh_group_impl(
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
                     FROM mesh_group_members a
                     JOIN mesh_group_members b ON b.group_id = a.group_id
                     JOIN mesh_groups g ON g.id = a.group_id
                     JOIN devices da ON da.node_id = a.node_id
                     JOIN devices db ON db.node_id = b.node_id
                     WHERE a.node_id = ?1
                       AND b.node_id = ?2
                       AND g.dissolved_at IS NULL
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

    pub(super) async fn list_mesh_group_peer_nodes_impl(
        &self,
        node_id: &str,
        now: DateTime<Utc>,
    ) -> Result<Vec<(NodeWithStatus, Vec<String>)>, StoreError> {
        let node_id = node_id.to_owned();
        let now_str = now.to_rfc3339();
        self.run(move |conn| {
            let mut stmt = conn
                .prepare(
                    "SELECT d.node_id, d.account_id, d.name, d.legacy_device_id,
                            d.os, d.arch, d.app_version, d.capabilities_json,
                            d.revoked_at, d.created_at, d.last_seen_at, d.machine_id, d.mesh_ip,
                            CASE WHEN e.expires_at IS NOT NULL AND e.expires_at > ?2 THEN 1 ELSE 0 END AS is_online,
                            mg.id AS mesh_group_id, e.direct_addrs_json, e.relay_url, d.mesh_domain
                     FROM mesh_group_members ms
                     JOIN mesh_groups mg ON mg.id = ms.group_id
                     JOIN mesh_group_members mp ON mp.group_id = mg.id
                     JOIN devices d ON d.node_id = mp.node_id
                     LEFT JOIN device_endpoints e ON e.node_id = d.node_id
                     WHERE ms.node_id = ?1
                       AND mp.node_id != ?1
                       AND mg.dissolved_at IS NULL
                       AND d.revoked_at IS NULL
                     ORDER BY d.last_seen_at DESC, mg.created_at ASC",
                )
                .map_err(map_sqlite_err)?;

            let mut by_node: HashMap<String, (NodeWithStatus, Vec<String>)> = HashMap::new();
            let rows = stmt
                .query_map(params![node_id, now_str], |r| {
                    let dev = read_device_row(r)?;
                    let online = r.get::<_, i64>(13)? != 0;
                    let gid: String = r.get(14)?;
                    let direct_addrs = parse_endpoint_addrs_json(r.get(15)?, online);
                    let relay_url = parse_endpoint_relay_url(r.get(16)?, online);
                    Ok((
                        NodeWithStatus {
                            device: dev,
                            online,
                            direct_addrs,
                            relay_url,
                        },
                        gid,
                    ))
                })
                .map_err(map_sqlite_err)?;
            for row in rows {
                let (nws, gid) = row.map_err(map_sqlite_err)?;
                by_node
                    .entry(nws.device.node_id.clone())
                    .and_modify(|(_, gids)| {
                        if !gids.contains(&gid) {
                            gids.push(gid.clone());
                        }
                    })
                    .or_insert_with(|| (nws, vec![gid]));
            }
            Ok(by_node.into_values().collect())
        })
        .await
    }

    pub(super) async fn create_mesh_group_impl(
        &self,
        _owner: &DeviceRecord,
        _req: &CreateMeshGroupRequest,
    ) -> Result<MeshGroupView, StoreError> {
        Err(StoreError::Forbidden(
            "每个注册账号即一个专属组网分组，不支持手动创建分组；请先注册/登录账号，或使用他人账号分组的邀请码加入"
                .into(),
        ))
    }

    pub(super) async fn list_mesh_groups_for_node_impl(
        &self,
        requester: &DeviceRecord,
        now: DateTime<Utc>,
    ) -> Result<Vec<MeshGroupView>, StoreError> {
        let requester = requester.clone();
        let now_str = now.to_rfc3339();
        let hub_sk = self.hub_signing_key();
        self.run(move |conn| {
            // Auto-ensure password account's dedicated group + fixed invite exists even for legacy accounts.
            {
                let tx = conn.transaction().map_err(map_sqlite_err)?;
                let _ = ensure_account_default_mesh_group_sync(
                    &tx,
                    &requester.account_id,
                    Some(&requester.node_id),
                    &now_str,
                    hub_sk.as_ref(),
                )?;
                tx.commit().map_err(map_sqlite_err)?;
            }

            let mut stmt = conn
                .prepare(
                    "SELECT g.id
                     FROM mesh_groups g
                     JOIN mesh_group_members m ON m.group_id = g.id
                     WHERE m.node_id = ?1 AND g.dissolved_at IS NULL
                     ORDER BY
                       CASE WHEN g.owner_account_id = ?2 AND g.is_account_default = 1 THEN 0 ELSE 1 END ASC,
                       g.is_account_default DESC,
                       g.created_at ASC",
                )
                .map_err(map_sqlite_err)?;
            let ids: Vec<String> = stmt
                .query_map(params![requester.node_id, requester.account_id], |r| r.get(0))
                .map_err(map_sqlite_err)?
                .collect::<Result<Vec<_>, _>>()
                .map_err(map_sqlite_err)?;
            drop(stmt);

            let mut groups = Vec::with_capacity(ids.len());
            for gid in ids {
                if let Some(view) = fetch_mesh_group_view_sync(
                    conn,
                    &gid,
                    Some(&requester.node_id),
                    Some(&requester.account_id),
                    &now_str,
                    hub_sk.as_ref(),
                    false,
                )? {
                    groups.push(view);
                }
            }
            Ok(groups)
        })
        .await
    }

    pub(super) async fn get_mesh_group_impl(
        &self,
        group_id: &str,
        requester: &DeviceRecord,
        now: DateTime<Utc>,
    ) -> Result<Option<MeshGroupView>, StoreError> {
        let group_id = group_id.to_owned();
        let requester = requester.clone();
        let now_str = now.to_rfc3339();
        let hub_sk = self.hub_signing_key();
        self.run(move |conn| {
            let is_member: Option<i64> = conn
                .query_row(
                    "SELECT 1 FROM mesh_group_members WHERE group_id = ?1 AND node_id = ?2",
                    params![group_id, requester.node_id],
                    |r| r.get(0),
                )
                .optional()
                .map_err(map_sqlite_err)?;
            if is_member.is_none() {
                return Err(StoreError::Forbidden("not a member of this mesh group".into()));
            }
            fetch_mesh_group_view_sync(
                conn,
                &group_id,
                Some(&requester.node_id),
                Some(&requester.account_id),
                &now_str,
                hub_sk.as_ref(),
                false,
            )
        })
        .await
    }

    pub(super) async fn update_mesh_group_impl(
        &self,
        group_id: &str,
        actor: &DeviceRecord,
        req: &UpdateMeshGroupRequest,
        now: DateTime<Utc>,
    ) -> Result<(MeshGroupView, Vec<String>), StoreError> {
        let group_id = group_id.to_owned();
        let actor = actor.clone();
        let req = req.clone();
        let now_str = now.to_rfc3339();
        let hub_sk = self.hub_signing_key();
        self.run(move |conn| {
            let (_is_owner, is_admin, _is_default) =
                is_mesh_group_manager_sync(conn, &group_id, &actor)?;
            if !is_admin {
                return Err(StoreError::Forbidden(
                    "only mesh group owner/admin can update group settings".into(),
                ));
            }
            if let Some(ref raw_name) = req.name {
                let clean = raw_name.trim();
                if clean.is_empty() || clean.chars().count() > 80 {
                    return Err(StoreError::InvalidInput(
                        "mesh group name must be 1..=80 characters".into(),
                    ));
                }
                conn.execute(
                    "UPDATE mesh_groups SET name = ?2, updated_at = ?3 WHERE id = ?1",
                    params![group_id, clean, now_str],
                )
                .map_err(map_sqlite_err)?;
            }
            if let Some(ref raw_desc) = req.description {
                let clean: String = raw_desc.trim().chars().take(500).collect();
                conn.execute(
                    "UPDATE mesh_groups SET description = ?2, updated_at = ?3 WHERE id = ?1",
                    params![group_id, clean, now_str],
                )
                .map_err(map_sqlite_err)?;
            }
            let members = list_active_mesh_group_member_ids_sync(conn, &group_id)?;
            let view = fetch_mesh_group_view_sync(
                conn,
                &group_id,
                Some(&actor.node_id),
                Some(&actor.account_id),
                &now_str,
                hub_sk.as_ref(),
                false,
            )?
            .ok_or_else(|| StoreError::NotFound("mesh group not found".into()))?;
            Ok((view, members))
        })
        .await
    }

    pub(super) async fn delete_mesh_group_impl(
        &self,
        group_id: &str,
        actor: &DeviceRecord,
        now: DateTime<Utc>,
    ) -> Result<Vec<String>, StoreError> {
        let group_id = group_id.to_owned();
        let actor = actor.clone();
        let now_str = now.to_rfc3339();
        self.run(move |conn| {
            let (is_owner, _is_admin, is_default) =
                is_mesh_group_manager_sync(conn, &group_id, &actor)?;
            if !is_owner {
                return Err(StoreError::Forbidden(
                    "only mesh group owner can dissolve the group".into(),
                ));
            }
            if is_default {
                return Err(StoreError::InvalidInput(
                    "cannot dissolve personal account default mesh group".into(),
                ));
            }
            let members = list_active_mesh_group_member_ids_sync(conn, &group_id)?;
            let tx = conn.transaction().map_err(map_sqlite_err)?;
            tx.execute(
                "UPDATE mesh_groups SET dissolved_at = ?2, updated_at = ?2 WHERE id = ?1",
                params![group_id, now_str],
            )
            .map_err(map_sqlite_err)?;
            tx.execute(
                "UPDATE mesh_group_invites SET revoked_at = COALESCE(revoked_at, ?2) WHERE group_id = ?1",
                params![group_id, now_str],
            )
            .map_err(map_sqlite_err)?;
            tx.execute(
                "DELETE FROM mesh_group_members WHERE group_id = ?1",
                params![group_id],
            )
            .map_err(map_sqlite_err)?;
            let _ = tx.execute(
                "INSERT INTO audit_logs (actor_node_id, action, target, detail_json, created_at)
                 VALUES (?1, 'mesh_group.delete', ?2, '{}', ?3)",
                params![actor.node_id, group_id, now_str],
            );
            tx.commit().map_err(map_sqlite_err)?;
            Ok(members)
        })
        .await
    }

    pub(super) async fn create_mesh_group_invite_impl(
        &self,
        group_id: &str,
        actor: &DeviceRecord,
        req: &CreateMeshGroupInviteRequest,
        now: DateTime<Utc>,
    ) -> Result<MeshGroupInviteView, StoreError> {
        let group_id = group_id.to_owned();
        let actor = actor.clone();
        let req = req.clone();
        let now_str = now.to_rfc3339();
        let hub_sk = self.hub_signing_key();
        self.run(move |conn| {
            let (_is_owner, is_admin, _is_default) =
                is_mesh_group_manager_sync(conn, &group_id, &actor)?;
            if !is_admin {
                return Err(StoreError::Forbidden(
                    "only mesh group owner/admin can create invite codes".into(),
                ));
            }
            let max_uses = req.max_uses.filter(|&v| v > 0);
            let expires_at = req
                .ttl_secs
                .map(|s| (now + Duration::seconds(s.clamp(60, 365 * 24 * 3600) as i64)).to_rfc3339());

            let code = match req
                .custom_code
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                Some(raw) => validate_custom_mesh_group_code(raw)?,
                None => generate_mesh_group_code(),
            };
            let code_hash = sha256_hex(&code);
            let duplicate: Option<i64> = conn
                .query_row(
                    "SELECT 1 FROM mesh_group_invites WHERE code_hash = ?1",
                    params![code_hash],
                    |r| r.get(0),
                )
                .optional()
                .map_err(map_sqlite_err)?;
            if duplicate.is_some() {
                return Err(StoreError::Conflict(
                    "该邀请码不可用，请更换其他邀请码".into(),
                ));
            }
            let aad = format!("mesh_group_invite:{group_id}");
            let code_sealed = seal_code_for_node_id(&actor.node_id, &aad, &code);
            let code_hub_sealed = seal_code_for_hub(hub_sk.as_ref(), &aad, &code);
            let invite_id = format!("mgi_{}", &Uuid::new_v4().simple().to_string()[..16]);

            let tx = conn.transaction().map_err(map_sqlite_err)?;
            if req.revoke_existing {
                tx.execute(
                    "UPDATE mesh_group_invites
                     SET revoked_at = COALESCE(revoked_at, ?2)
                     WHERE group_id = ?1 AND revoked_at IS NULL",
                    params![group_id, now_str],
                )
                .map_err(map_sqlite_err)?;
            }
            tx.execute(
                "INSERT INTO mesh_group_invites
                    (id, group_id, code_hash, code_sealed, code_hub_sealed, created_by_node_id,
                     max_uses, used_count, expires_at, revoked_at, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 0, ?8, NULL, ?9)",
                params![
                    invite_id,
                    group_id,
                    code_hash,
                    code_sealed,
                    code_hub_sealed,
                    actor.node_id,
                    max_uses,
                    expires_at,
                    now_str,
                ],
            )
            .map_err(map_sqlite_err)?;
            tx.commit().map_err(map_sqlite_err)?;

            Ok(MeshGroupInviteView {
                id: invite_id,
                group_id,
                code: Some(code),
                code_sealed,
                max_uses,
                used_count: 0,
                expires_at,
                created_at: now_str,
                revoked_at: None,
            })
        })
        .await
    }

    pub(super) async fn revoke_mesh_group_invite_impl(
        &self,
        group_id: &str,
        invite_id: &str,
        actor: &DeviceRecord,
        now: DateTime<Utc>,
    ) -> Result<(), StoreError> {
        let group_id = group_id.to_owned();
        let invite_id = invite_id.to_owned();
        let actor = actor.clone();
        let now_str = now.to_rfc3339();
        self.run(move |conn| {
            let (_is_owner, is_admin, _) = is_mesh_group_manager_sync(conn, &group_id, &actor)?;
            if !is_admin {
                return Err(StoreError::Forbidden(
                    "only mesh group owner/admin can revoke invite codes".into(),
                ));
            }
            let updated = conn
                .execute(
                    "UPDATE mesh_group_invites
                     SET revoked_at = COALESCE(revoked_at, ?3)
                     WHERE group_id = ?1 AND id = ?2",
                    params![group_id, invite_id, now_str],
                )
                .map_err(map_sqlite_err)?;
            if updated == 0 {
                return Err(StoreError::NotFound("mesh group invite not found".into()));
            }
            Ok(())
        })
        .await
    }

    pub(super) async fn join_mesh_group_by_code_impl(
        &self,
        code: &str,
        joiner: &DeviceRecord,
        now: DateTime<Utc>,
    ) -> Result<(MeshGroupView, Vec<String>), StoreError> {
        let normalized = normalize_invite_code(code);
        if normalized.starts_with("RC1-") || normalized.starts_with("RCP-") {
            return Err(StoreError::InvalidInput(
                "这是独立远程控制邀请码，请前往「远程控制」页面使用，不会加入设备组网分组".into(),
            ));
        }
        let code_hash = sha256_hex(&normalized);
        let joiner = joiner.clone();
        let now_str = now.to_rfc3339();
        let hub_sk = self.hub_signing_key();

        self.run(move |conn| {
            let tx = conn.transaction().map_err(map_sqlite_err)?;
            let row = tx
                .query_row(
                    "SELECT i.id, i.group_id, i.max_uses, i.used_count, i.expires_at, i.revoked_at,
                            g.dissolved_at
                     FROM mesh_group_invites i
                     JOIN mesh_groups g ON g.id = i.group_id
                     WHERE i.code_hash = ?1",
                    params![code_hash],
                    |r| {
                        Ok((
                            r.get::<_, String>(0)?,
                            r.get::<_, String>(1)?,
                            r.get::<_, Option<i64>>(2)?,
                            r.get::<_, i64>(3)?,
                            r.get::<_, Option<String>>(4)?,
                            r.get::<_, Option<String>>(5)?,
                            r.get::<_, Option<String>>(6)?,
                        ))
                    },
                )
                .optional()
                .map_err(map_sqlite_err)?
                .ok_or_else(|| StoreError::NotFound("分组邀请码无效或已失效".into()))?;

            let (invite_id, group_id, max_uses, used_count, expires_at, revoked_at, dissolved_at) =
                row;
            if revoked_at.is_some() || dissolved_at.is_some() {
                return Err(StoreError::InvalidInput("分组邀请码无效或已失效".into()));
            }
            if let Some(ref exp) = expires_at {
                if parse_dt(exp)? <= now {
                    return Err(StoreError::InvalidInput("分组邀请码已过期".into()));
                }
            }

            let already_member: Option<i64> = tx
                .query_row(
                    "SELECT 1 FROM mesh_group_members WHERE group_id = ?1 AND node_id = ?2",
                    params![group_id, joiner.node_id],
                    |r| r.get(0),
                )
                .optional()
                .map_err(map_sqlite_err)?;

            if already_member.is_none() {
                if let Some(limit) = max_uses {
                    if used_count >= limit {
                        return Err(StoreError::InvalidInput("分组邀请码已达到使用次数上限".into()));
                    }
                }
                tx.execute(
                    "INSERT INTO mesh_group_members (group_id, node_id, role, joined_at, joined_via_invite_id)
                     VALUES (?1, ?2, 'member', ?3, ?4)",
                    params![group_id, joiner.node_id, now_str, invite_id],
                )
                .map_err(map_sqlite_err)?;
                tx.execute(
                    "UPDATE mesh_group_invites SET used_count = used_count + 1 WHERE id = ?1",
                    params![invite_id],
                )
                .map_err(map_sqlite_err)?;
                tx.execute(
                    "UPDATE mesh_groups SET updated_at = ?2 WHERE id = ?1",
                    params![group_id, now_str],
                )
                .map_err(map_sqlite_err)?;
                let _ = tx.execute(
                    "INSERT INTO audit_logs (actor_node_id, action, target, detail_json, created_at)
                     VALUES (?1, 'mesh_group.join', ?2, ?3, ?4)",
                    params![
                        joiner.node_id,
                        group_id,
                        serde_json::json!({ "invite_id": invite_id }).to_string(),
                        now_str
                    ],
                );
            }

            let members = list_active_mesh_group_member_ids_sync(&tx, &group_id)?;
            let view = fetch_mesh_group_view_sync(
                &tx,
                &group_id,
                Some(&joiner.node_id),
                Some(&joiner.account_id),
                &now_str,
                hub_sk.as_ref(),
                false,
            )?
            .ok_or_else(|| StoreError::NotFound("mesh group not found".into()))?;
            tx.commit().map_err(map_sqlite_err)?;
            Ok((view, members))
        })
        .await
    }

    pub(super) async fn update_mesh_group_member_impl(
        &self,
        group_id: &str,
        target_node_id: &str,
        actor: &DeviceRecord,
        new_role: MeshGroupRole,
        now: DateTime<Utc>,
    ) -> Result<(MeshGroupMemberView, Vec<String>), StoreError> {
        let group_id = group_id.to_owned();
        let target_node_id = target_node_id.to_owned();
        let actor = actor.clone();
        let now_str = now.to_rfc3339();
        self.run(move |conn| {
            let (is_owner, _is_admin, is_default) =
                is_mesh_group_manager_sync(conn, &group_id, &actor)?;
            if !is_owner {
                return Err(StoreError::Forbidden(
                    "only mesh group owner can change member roles".into(),
                ));
            }
            if is_default && new_role == MeshGroupRole::Owner {
                return Err(StoreError::InvalidInput(
                    "账号分组的所有权归属注册账号，不支持转让群主".into(),
                ));
            }
            let tx = conn.transaction().map_err(map_sqlite_err)?;
            let exists: Option<(String, String)> = tx
                .query_row(
                    "SELECT m.role, d.account_id
                     FROM mesh_group_members m
                     JOIN devices d ON d.node_id = m.node_id
                     WHERE m.group_id = ?1 AND m.node_id = ?2",
                    params![group_id, target_node_id],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()
                .map_err(map_sqlite_err)?;
            let Some((existing_role, target_account_id)) = exists else {
                return Err(StoreError::NotFound("target member not in mesh group".into()));
            };
            if is_default {
                let owner_account_id: Option<String> = tx
                    .query_row(
                        "SELECT owner_account_id FROM mesh_groups WHERE id = ?1",
                        params![group_id],
                        |r| r.get(0),
                    )
                    .optional()
                    .map_err(map_sqlite_err)?
                    .flatten();
                if owner_account_id.as_deref() == Some(target_account_id.as_str()) {
                    return Err(StoreError::InvalidInput(
                        "同账号已登录设备自动拥有账号分组权限，无需单独调整角色".into(),
                    ));
                }
            }
            if new_role == MeshGroupRole::Owner {
                // Demote previous owner to admin and transfer group ownership cleanly.
                tx.execute(
                    "UPDATE mesh_group_members SET role = 'admin' WHERE group_id = ?1 AND role = 'owner'",
                    params![group_id],
                )
                .map_err(map_sqlite_err)?;
                tx.execute(
                    "UPDATE mesh_group_members SET role = 'owner' WHERE group_id = ?1 AND node_id = ?2",
                    params![group_id, target_node_id],
                )
                .map_err(map_sqlite_err)?;
                tx.execute(
                    "UPDATE mesh_groups
                     SET owner_node_id = ?2, owner_account_id = ?3, updated_at = ?4
                     WHERE id = ?1",
                    params![group_id, target_node_id, target_account_id, now_str],
                )
                .map_err(map_sqlite_err)?;
            } else {
                if existing_role == "owner" {
                    return Err(StoreError::InvalidInput(
                        "transfer ownership to another member before stepping down".into(),
                    ));
                }
                tx.execute(
                    "UPDATE mesh_group_members SET role = ?3 WHERE group_id = ?1 AND node_id = ?2",
                    params![group_id, target_node_id, new_role.as_str()],
                )
                .map_err(map_sqlite_err)?;
            }

            let members = fetch_mesh_group_members_sync(&tx, &group_id, &now_str)?;
            let member_ids: Vec<String> = members.iter().map(|m| m.node_id.clone()).collect();
            let updated = members
                .into_iter()
                .find(|m| m.node_id == target_node_id)
                .ok_or_else(|| StoreError::NotFound("member missing after update".into()))?;
            tx.commit().map_err(map_sqlite_err)?;
            Ok((updated, member_ids))
        })
        .await
    }

    pub(super) async fn remove_mesh_group_member_impl(
        &self,
        group_id: &str,
        target_node_id: &str,
        actor: &DeviceRecord,
        now: DateTime<Utc>,
    ) -> Result<Vec<String>, StoreError> {
        let group_id = group_id.to_owned();
        let target_node_id = target_node_id.to_owned();
        let actor = actor.clone();
        let now_str = now.to_rfc3339();
        self.run(move |conn| {
            let (is_owner, is_admin, is_default) =
                is_mesh_group_manager_sync(conn, &group_id, &actor)?;
            let is_self = actor.node_id == target_node_id;
            let (target_role, target_account_id): (String, String) = conn
                .query_row(
                    "SELECT m.role, d.account_id
                     FROM mesh_group_members m
                     JOIN devices d ON d.node_id = m.node_id
                     WHERE m.group_id = ?1 AND m.node_id = ?2",
                    params![group_id, target_node_id],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()
                .map_err(map_sqlite_err)?
                .ok_or_else(|| StoreError::NotFound("target member not in mesh group".into()))?;

            if is_default {
                let owner_account_id: Option<String> = conn
                    .query_row(
                        "SELECT owner_account_id FROM mesh_groups WHERE id = ?1",
                        params![group_id],
                        |r| r.get(0),
                    )
                    .optional()
                    .map_err(map_sqlite_err)?
                    .flatten();
                if owner_account_id.as_deref() == Some(target_account_id.as_str()) {
                    return Err(StoreError::InvalidInput(
                        "同账号已登录设备请通过退出账号或吊销设备来移出".into(),
                    ));
                }
            } else if target_role == "owner" {
                return Err(StoreError::InvalidInput(
                    "群主不能直接退出，请先转让群主或解散分组".into(),
                ));
            }
            if !is_self {
                if target_role == "admin" && !is_owner {
                    return Err(StoreError::Forbidden(
                        "only mesh group owner can remove an admin".into(),
                    ));
                }
                if !is_admin {
                    return Err(StoreError::Forbidden(
                        "only mesh group owner/admin can remove members".into(),
                    ));
                }
            }

            let mut affected = list_active_mesh_group_member_ids_sync(conn, &group_id)?;
            if !affected.contains(&target_node_id) {
                affected.push(target_node_id.clone());
            }

            let tx = conn.transaction().map_err(map_sqlite_err)?;
            tx.execute(
                "DELETE FROM mesh_group_members WHERE group_id = ?1 AND node_id = ?2",
                params![group_id, target_node_id],
            )
            .map_err(map_sqlite_err)?;
            tx.execute(
                "UPDATE mesh_groups SET updated_at = ?2 WHERE id = ?1",
                params![group_id, now_str],
            )
            .map_err(map_sqlite_err)?;
            let _ = tx.execute(
                "INSERT INTO audit_logs (actor_node_id, action, target, detail_json, created_at)
                 VALUES (?1, 'mesh_group.member_remove', ?2, ?3, ?4)",
                params![
                    actor.node_id,
                    group_id,
                    serde_json::json!({ "removed_node_id": target_node_id }).to_string(),
                    now_str
                ],
            );
            tx.commit().map_err(map_sqlite_err)?;
            Ok(affected)
        })
        .await
    }

    // ------------------------------------------------------------------------
    // Server-side Admin Mesh Group Management
    // ------------------------------------------------------------------------

    pub(super) async fn admin_list_mesh_groups_impl(
        &self,
        now: DateTime<Utc>,
    ) -> Result<Vec<MeshGroupView>, StoreError> {
        let now_str = now.to_rfc3339();
        let hub_sk = self.hub_signing_key();
        self.run(move |conn| {
            let mut stmt = conn
                .prepare(
                    "SELECT id FROM mesh_groups
                     WHERE dissolved_at IS NULL
                     ORDER BY created_at DESC",
                )
                .map_err(map_sqlite_err)?;
            let ids: Vec<String> = stmt
                .query_map([], |r| r.get(0))
                .map_err(map_sqlite_err)?
                .collect::<Result<Vec<_>, _>>()
                .map_err(map_sqlite_err)?;
            drop(stmt);

            let mut groups = Vec::with_capacity(ids.len());
            for gid in ids {
                if let Some(view) = fetch_mesh_group_view_sync(
                    conn,
                    &gid,
                    None,
                    None,
                    &now_str,
                    hub_sk.as_ref(),
                    true,
                )? {
                    groups.push(view);
                }
            }
            Ok(groups)
        })
        .await
    }

    pub(super) async fn admin_create_mesh_group_impl(
        &self,
        req: &AdminCreateMeshGroupRequest,
        now: DateTime<Utc>,
    ) -> Result<MeshGroupView, StoreError> {
        let name = req.name.trim().to_owned();
        if name.is_empty() || name.chars().count() > 80 {
            return Err(StoreError::InvalidInput(
                "mesh group name must be 1..=80 characters".into(),
            ));
        }
        let desc: String = req.description.trim().chars().take(500).collect();
        let code = match req
            .fixed_code
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            Some(raw) => validate_custom_mesh_group_code(raw)?,
            None => generate_mesh_group_code(),
        };
        let code_hash = sha256_hex(&code);
        let now_str = now.to_rfc3339();
        let hub_sk = self.hub_signing_key();

        self.run(move |conn| {
            let duplicate: Option<i64> = conn
                .query_row(
                    "SELECT 1 FROM mesh_group_invites WHERE code_hash = ?1",
                    params![code_hash],
                    |r| r.get(0),
                )
                .optional()
                .map_err(map_sqlite_err)?;
            if duplicate.is_some() {
                return Err(StoreError::Conflict(
                    "该邀请码不可用，请更换其他邀请码".into(),
                ));
            }

            let group_id = format!("mg_{}", &Uuid::new_v4().simple().to_string()[..16]);
            let invite_id = format!("mgi_{}", &Uuid::new_v4().simple().to_string()[..16]);
            let aad = format!("mesh_group_invite:{group_id}");
            let code_hub_sealed = seal_code_for_hub(hub_sk.as_ref(), &aad, &code);
            let tx = conn.transaction().map_err(map_sqlite_err)?;

            tx.execute(
                "INSERT INTO mesh_groups
                    (id, name, description, is_account_default, owner_node_id, owner_account_id,
                     created_at, updated_at, dissolved_at)
                 VALUES (?1, ?2, ?3, 0, NULL, NULL, ?4, ?4, NULL)",
                params![group_id, name, desc, now_str],
            )
            .map_err(map_sqlite_err)?;

            tx.execute(
                "INSERT INTO mesh_group_invites
                    (id, group_id, code_hash, code_sealed, code_hub_sealed, created_by_node_id,
                     max_uses, used_count, expires_at, revoked_at, created_at)
                 VALUES (?1, ?2, ?3, NULL, ?4, NULL, NULL, 0, NULL, NULL, ?5)",
                params![invite_id, group_id, code_hash, code_hub_sealed, now_str],
            )
            .map_err(map_sqlite_err)?;

            let detail = serde_json::json!({ "name": name, "admin_created": true });
            let _ = tx.execute(
                "INSERT INTO audit_logs (actor_node_id, action, target, detail_json, created_at)
                 VALUES (NULL, 'mesh_group.admin_create', ?1, ?2, ?3)",
                params![group_id, detail.to_string(), now_str],
            );

            let mut view =
                fetch_mesh_group_view_sync(&tx, &group_id, None, None, &now_str, hub_sk.as_ref(), false)?
                    .ok_or_else(|| StoreError::Storage("mesh group missing after creation".into()))?;
            view.active_invite = Some(MeshGroupInviteView {
                id: invite_id,
                group_id,
                code: Some(code),
                code_sealed: None,
                max_uses: None,
                used_count: 0,
                expires_at: None,
                created_at: now_str,
                revoked_at: None,
            });
            tx.commit().map_err(map_sqlite_err)?;
            Ok(view)
        })
        .await
    }

    pub(super) async fn ensure_bootstrap_mesh_group_impl(
        &self,
        name: &str,
        fixed_code: &str,
        now: DateTime<Utc>,
    ) -> Result<MeshGroupView, StoreError> {
        let name = name.trim().to_owned();
        if name.is_empty() || name.chars().count() > 80 {
            return Err(StoreError::InvalidInput(
                "bootstrap mesh group name must be 1..=80 characters".into(),
            ));
        }
        let code = validate_custom_mesh_group_code(fixed_code)?;
        let code_hash = sha256_hex(&code);
        let now_str = now.to_rfc3339();
        let hub_sk = self.hub_signing_key();

        self.run(move |conn| {
            let tx = conn.transaction().map_err(map_sqlite_err)?;
            let existing: Option<(String, String, Option<String>)> = tx
                .query_row(
                    "SELECT i.id, i.group_id, g.dissolved_at
                     FROM mesh_group_invites i
                     JOIN mesh_groups g ON g.id = i.group_id
                     WHERE i.code_hash = ?1",
                    params![code_hash],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                )
                .optional()
                .map_err(map_sqlite_err)?;

            let (invite_id, group_id) = if let Some((iid, gid, dissolved_at)) = existing {
                let aad = format!("mesh_group_invite:{gid}");
                let code_hub_sealed = seal_code_for_hub(hub_sk.as_ref(), &aad, &code);
                if dissolved_at.is_some() {
                    tx.execute(
                        "UPDATE mesh_groups SET dissolved_at = NULL, name = ?2, updated_at = ?3 WHERE id = ?1",
                        params![gid, name, now_str],
                    )
                    .map_err(map_sqlite_err)?;
                }
                tx.execute(
                    "UPDATE mesh_group_invites
                     SET revoked_at = NULL, expires_at = NULL, max_uses = NULL,
                         code_hub_sealed = COALESCE(code_hub_sealed, ?2)
                     WHERE id = ?1",
                    params![iid, code_hub_sealed],
                )
                .map_err(map_sqlite_err)?;
                (iid, gid)
            } else {
                let gid = format!("mg_{}", &Uuid::new_v4().simple().to_string()[..16]);
                let iid = format!("mgi_{}", &Uuid::new_v4().simple().to_string()[..16]);
                let aad = format!("mesh_group_invite:{gid}");
                let code_hub_sealed = seal_code_for_hub(hub_sk.as_ref(), &aad, &code);
                tx.execute(
                    "INSERT INTO mesh_groups
                        (id, name, description, is_account_default, owner_node_id, owner_account_id,
                         created_at, updated_at, dissolved_at)
                     VALUES (?1, ?2, ?3, 0, NULL, NULL, ?4, ?4, NULL)",
                    params![
                        gid,
                        name,
                        "Hub bootstrap fixed-invite Mesh group",
                        now_str,
                    ],
                )
                .map_err(map_sqlite_err)?;
                tx.execute(
                    "INSERT INTO mesh_group_invites
                        (id, group_id, code_hash, code_sealed, code_hub_sealed, created_by_node_id,
                         max_uses, used_count, expires_at, revoked_at, created_at)
                     VALUES (?1, ?2, ?3, NULL, ?4, NULL, NULL, 0, NULL, NULL, ?5)",
                    params![iid, gid, code_hash, code_hub_sealed, now_str],
                )
                .map_err(map_sqlite_err)?;
                (iid, gid)
            };

            let mut view =
                fetch_mesh_group_view_sync(&tx, &group_id, None, None, &now_str, hub_sk.as_ref(), false)?
                    .ok_or_else(|| StoreError::Storage("bootstrap mesh group missing".into()))?;
            let used_count: i64 = tx
                .query_row(
                    "SELECT used_count FROM mesh_group_invites WHERE id = ?1",
                    params![invite_id],
                    |r| r.get(0),
                )
                .unwrap_or(0);
            view.active_invite = Some(MeshGroupInviteView {
                id: invite_id,
                group_id,
                code: Some(code),
                code_sealed: None,
                max_uses: None,
                used_count,
                expires_at: None,
                created_at: now_str,
                revoked_at: None,
            });
            tx.commit().map_err(map_sqlite_err)?;
            Ok(view)
        })
        .await
    }

    pub(super) async fn admin_add_mesh_group_member_impl(
        &self,
        group_id: &str,
        node_id: &str,
        role: MeshGroupRole,
        now: DateTime<Utc>,
    ) -> Result<(MeshGroupView, Vec<String>), StoreError> {
        let group_id = group_id.to_owned();
        let node_id = node_id.to_owned();
        let now_str = now.to_rfc3339();
        let hub_sk = self.hub_signing_key();
        self.run(move |conn| {
            let tx = conn.transaction().map_err(map_sqlite_err)?;
            let exists_grp: Option<i64> = tx
                .query_row(
                    "SELECT 1 FROM mesh_groups WHERE id = ?1 AND dissolved_at IS NULL",
                    params![group_id],
                    |r| r.get(0),
                )
                .optional()
                .map_err(map_sqlite_err)?;
            if exists_grp.is_none() {
                return Err(StoreError::NotFound("mesh group not found".into()));
            }
            let dev_active: Option<i64> = tx
                .query_row(
                    "SELECT 1 FROM devices WHERE node_id = ?1 AND revoked_at IS NULL",
                    params![node_id],
                    |r| r.get(0),
                )
                .optional()
                .map_err(map_sqlite_err)?;
            if dev_active.is_none() {
                return Err(StoreError::NotFound("active device not found".into()));
            }
            let effective_role = if role == MeshGroupRole::Owner {
                MeshGroupRole::Admin
            } else {
                role
            };
            tx.execute(
                "INSERT INTO mesh_group_members (group_id, node_id, role, joined_at, joined_via_invite_id)
                 VALUES (?1, ?2, ?3, ?4, NULL)
                 ON CONFLICT(group_id, node_id) DO UPDATE SET role = excluded.role",
                params![group_id, node_id, effective_role.as_str(), now_str],
            )
            .map_err(map_sqlite_err)?;
            tx.execute(
                "UPDATE mesh_groups SET updated_at = ?2 WHERE id = ?1",
                params![group_id, now_str],
            )
            .map_err(map_sqlite_err)?;
            let members = list_active_mesh_group_member_ids_sync(&tx, &group_id)?;
            let view = fetch_mesh_group_view_sync(
                &tx,
                &group_id,
                None,
                None,
                &now_str,
                hub_sk.as_ref(),
                true,
            )?
            .ok_or_else(|| StoreError::NotFound("mesh group not found".into()))?;
            tx.commit().map_err(map_sqlite_err)?;
            Ok((view, members))
        })
        .await
    }

    pub(super) async fn admin_remove_mesh_group_member_impl(
        &self,
        group_id: &str,
        node_id: &str,
        now: DateTime<Utc>,
    ) -> Result<Vec<String>, StoreError> {
        let group_id = group_id.to_owned();
        let node_id = node_id.to_owned();
        let now_str = now.to_rfc3339();
        self.run(move |conn| {
            let mut affected = list_active_mesh_group_member_ids_sync(conn, &group_id)?;
            if !affected.contains(&node_id) {
                affected.push(node_id.clone());
            }
            let removed = conn
                .execute(
                    "DELETE FROM mesh_group_members WHERE group_id = ?1 AND node_id = ?2",
                    params![group_id, node_id],
                )
                .map_err(map_sqlite_err)?;
            if removed == 0 {
                return Err(StoreError::NotFound("member not found in mesh group".into()));
            }
            conn.execute(
                "UPDATE mesh_groups SET updated_at = ?2 WHERE id = ?1",
                params![group_id, now_str],
            )
            .map_err(map_sqlite_err)?;
            Ok(affected)
        })
        .await
    }

    pub(super) async fn admin_delete_mesh_group_impl(
        &self,
        group_id: &str,
        now: DateTime<Utc>,
    ) -> Result<Vec<String>, StoreError> {
        let group_id = group_id.to_owned();
        let now_str = now.to_rfc3339();
        self.run(move |conn| {
            let members = list_active_mesh_group_member_ids_sync(conn, &group_id)?;
            let tx = conn.transaction().map_err(map_sqlite_err)?;
            let updated = tx
                .execute(
                    "UPDATE mesh_groups SET dissolved_at = ?2, updated_at = ?2
                     WHERE id = ?1 AND dissolved_at IS NULL",
                    params![group_id, now_str],
                )
                .map_err(map_sqlite_err)?;
            if updated == 0 {
                return Err(StoreError::NotFound("mesh group not found".into()));
            }
            tx.execute(
                "UPDATE mesh_group_invites SET revoked_at = COALESCE(revoked_at, ?2) WHERE group_id = ?1",
                params![group_id, now_str],
            )
            .map_err(map_sqlite_err)?;
            tx.execute(
                "DELETE FROM mesh_group_members WHERE group_id = ?1",
                params![group_id],
            )
            .map_err(map_sqlite_err)?;
            tx.commit().map_err(map_sqlite_err)?;
            Ok(members)
        })
        .await
    }

    // ------------------------------------------------------------------------
    // Standalone Remote Control Invites (One-Time + Permanent) & Sessions
    // ------------------------------------------------------------------------

    pub(super) async fn get_control_invites_impl(
        &self,
        host_node_id: &str,
    ) -> Result<ControlInvitesResponse, StoreError> {
        let host_node_id = host_node_id.to_owned();
        self.run(move |conn| {
            let fetch_kind = |kind: ControlInviteKind| -> Result<Option<ControlInviteView>, StoreError> {
                conn.query_row(
                    "SELECT id, host_node_id, kind, code_sealed, version, enabled,
                            used_count, last_used_at, created_at
                     FROM control_invites
                     WHERE host_node_id = ?1 AND kind = ?2 AND revoked_at IS NULL
                     ORDER BY version DESC, created_at DESC
                     LIMIT 1",
                    params![host_node_id, kind.as_str()],
                    read_control_invite_row,
                )
                .optional()
                .map_err(map_sqlite_err)
            };
            Ok(ControlInvitesResponse {
                one_time: fetch_kind(ControlInviteKind::OneTime)?,
                permanent: fetch_kind(ControlInviteKind::Permanent)?,
            })
        })
        .await
    }

    pub(super) async fn refresh_control_invite_impl(
        &self,
        host_node_id: &str,
        kind: ControlInviteKind,
        now: DateTime<Utc>,
    ) -> Result<RefreshControlInviteStoreResult, StoreError> {
        let host_node_id = host_node_id.to_owned();
        let now_str = now.to_rfc3339();
        self.run(move |conn| {
            let tx = conn.transaction().map_err(map_sqlite_err)?;

            let prev_version: i64 = tx
                .query_row(
                    "SELECT COALESCE(MAX(version), 0)
                     FROM control_invites
                     WHERE host_node_id = ?1 AND kind = ?2",
                    params![host_node_id, kind.as_str()],
                    |r| r.get(0),
                )
                .map_err(map_sqlite_err)?;
            let next_version = prev_version + 1;

            tx.execute(
                "UPDATE control_invites
                 SET revoked_at = COALESCE(revoked_at, ?3)
                 WHERE host_node_id = ?1 AND kind = ?2 AND revoked_at IS NULL",
                params![host_node_id, kind.as_str(), now_str],
            )
            .map_err(map_sqlite_err)?;

            // When manually refreshing a PERMANENT invite code, immediately revoke all active
            // control sessions opened with older permanent versions so authority is revoked.
            let mut revoked_sessions = Vec::new();
            if kind == ControlInviteKind::Permanent {
                let mut stmt = tx
                    .prepare(
                        "SELECT id, controller_node_id
                         FROM control_sessions
                         WHERE host_node_id = ?1
                           AND invite_kind = 'permanent'
                           AND status = 'active'",
                    )
                    .map_err(map_sqlite_err)?;
                revoked_sessions = stmt
                    .query_map(params![host_node_id], |r| {
                        Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
                    })
                    .map_err(map_sqlite_err)?
                    .collect::<Result<Vec<_>, _>>()
                    .map_err(map_sqlite_err)?;
                drop(stmt);

                tx.execute(
                    "UPDATE control_sessions
                     SET status = 'revoked', closed_at = ?2
                     WHERE host_node_id = ?1
                       AND invite_kind = 'permanent'
                       AND status = 'active'",
                    params![host_node_id, now_str],
                )
                .map_err(map_sqlite_err)?;
            }

            let code = generate_control_code(kind);
            let code_hash = sha256_hex(&code);
            let aad = format!("control_invite:{}", kind.as_str());
            let code_sealed = seal_code_for_node_id(&host_node_id, &aad, &code);
            let invite_id = format!("ci_{}", &Uuid::new_v4().simple().to_string()[..16]);

            tx.execute(
                "INSERT INTO control_invites
                    (id, host_node_id, kind, code_hash, code_sealed, version, enabled,
                     used_count, last_used_at, created_at, revoked_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, 1, 0, NULL, ?7, NULL)",
                params![
                    invite_id,
                    host_node_id,
                    kind.as_str(),
                    code_hash,
                    code_sealed,
                    next_version,
                    now_str,
                ],
            )
            .map_err(map_sqlite_err)?;

            let _ = tx.execute(
                "INSERT INTO audit_logs (actor_node_id, action, target, detail_json, created_at)
                 VALUES (?1, 'control_invite.refresh', ?1, ?2, ?3)",
                params![
                    host_node_id,
                    serde_json::json!({
                        "kind": kind.as_str(),
                        "version": next_version,
                        "revoked_sessions": revoked_sessions.len(),
                    })
                    .to_string(),
                    now_str,
                ],
            );

            tx.commit().map_err(map_sqlite_err)?;

            Ok(RefreshControlInviteStoreResult {
                invite: ControlInviteView {
                    id: invite_id,
                    host_node_id,
                    kind,
                    code: Some(code),
                    code_sealed,
                    version: next_version,
                    enabled: true,
                    used_count: 0,
                    last_used_at: None,
                    created_at: now_str,
                },
                revoked_sessions,
            })
        })
        .await
    }

    pub(super) async fn set_control_invite_enabled_impl(
        &self,
        host_node_id: &str,
        kind: ControlInviteKind,
        enabled: bool,
        now: DateTime<Utc>,
    ) -> Result<RefreshControlInviteStoreResult, StoreError> {
        let host_node_id = host_node_id.to_owned();
        let now_str = now.to_rfc3339();
        self.run(move |conn| {
            let tx = conn.transaction().map_err(map_sqlite_err)?;
            let existing = tx
                .query_row(
                    "SELECT id, host_node_id, kind, code_sealed, version, enabled,
                            used_count, last_used_at, created_at
                     FROM control_invites
                     WHERE host_node_id = ?1 AND kind = ?2 AND revoked_at IS NULL
                     ORDER BY version DESC, created_at DESC
                     LIMIT 1",
                    params![host_node_id, kind.as_str()],
                    read_control_invite_row,
                )
                .optional()
                .map_err(map_sqlite_err)?;

            let mut invite = match existing {
                Some(mut inv) => {
                    tx.execute(
                        "UPDATE control_invites SET enabled = ?2 WHERE id = ?1",
                        params![inv.id, if enabled { 1i64 } else { 0i64 }],
                    )
                    .map_err(map_sqlite_err)?;
                    inv.enabled = enabled;
                    inv
                }
                None if enabled => {
                    // Turning on before ever creating: initialize a fresh invite automatically.
                    let code = generate_control_code(kind);
                    let code_hash = sha256_hex(&code);
                    let aad = format!("control_invite:{}", kind.as_str());
                    let code_sealed = seal_code_for_node_id(&host_node_id, &aad, &code);
                    let invite_id = format!("ci_{}", &Uuid::new_v4().simple().to_string()[..16]);
                    tx.execute(
                        "INSERT INTO control_invites
                            (id, host_node_id, kind, code_hash, code_sealed, version, enabled,
                             used_count, last_used_at, created_at, revoked_at)
                         VALUES (?1, ?2, ?3, ?4, ?5, 1, 1, 0, NULL, ?6, NULL)",
                        params![
                            invite_id,
                            host_node_id,
                            kind.as_str(),
                            code_hash,
                            code_sealed,
                            now_str,
                        ],
                    )
                    .map_err(map_sqlite_err)?;
                    ControlInviteView {
                        id: invite_id,
                        host_node_id: host_node_id.clone(),
                        kind,
                        code: Some(code),
                        code_sealed,
                        version: 1,
                        enabled: true,
                        used_count: 0,
                        last_used_at: None,
                        created_at: now_str.clone(),
                    }
                }
                None => {
                    return Err(StoreError::NotFound(
                        "control invite not created yet".into(),
                    ));
                }
            };

            let mut revoked_sessions = Vec::new();
            if !enabled && kind == ControlInviteKind::Permanent {
                let mut stmt = tx
                    .prepare(
                        "SELECT id, controller_node_id
                         FROM control_sessions
                         WHERE host_node_id = ?1
                           AND invite_kind = 'permanent'
                           AND status = 'active'",
                    )
                    .map_err(map_sqlite_err)?;
                revoked_sessions = stmt
                    .query_map(params![host_node_id], |r| {
                        Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
                    })
                    .map_err(map_sqlite_err)?
                    .collect::<Result<Vec<_>, _>>()
                    .map_err(map_sqlite_err)?;
                drop(stmt);
                tx.execute(
                    "UPDATE control_sessions
                     SET status = 'revoked', closed_at = ?2
                     WHERE host_node_id = ?1
                       AND invite_kind = 'permanent'
                       AND status = 'active'",
                    params![host_node_id, now_str],
                )
                .map_err(map_sqlite_err)?;
            }

            tx.commit().map_err(map_sqlite_err)?;
            invite.enabled = enabled;
            Ok(RefreshControlInviteStoreResult {
                invite,
                revoked_sessions,
            })
        })
        .await
    }

    pub(super) async fn redeem_control_invite_impl(
        &self,
        code: &str,
        controller: &DeviceRecord,
        now: DateTime<Utc>,
    ) -> Result<RedeemControlInviteStoreResult, StoreError> {
        let normalized = normalize_invite_code(code);
        if normalized.starts_with("MG-") {
            return Err(StoreError::InvalidInput(
                "这是 Mesh 分组邀请码，请前往「设备管理」加入设备分组".into(),
            ));
        }
        let code_hash = sha256_hex(&normalized);
        let controller = controller.clone();
        let now_str = now.to_rfc3339();
        let expires_at = (now + Duration::hours(12)).to_rfc3339();

        self.run(move |conn| {
            let tx = conn.transaction().map_err(map_sqlite_err)?;
            let row = tx
                .query_row(
                    "SELECT id, host_node_id, kind, version, enabled, revoked_at
                     FROM control_invites
                     WHERE code_hash = ?1",
                    params![code_hash],
                    |r| {
                        Ok((
                            r.get::<_, String>(0)?,
                            r.get::<_, String>(1)?,
                            r.get::<_, String>(2)?,
                            r.get::<_, i64>(3)?,
                            r.get::<_, i64>(4)? != 0,
                            r.get::<_, Option<String>>(5)?,
                        ))
                    },
                )
                .optional()
                .map_err(map_sqlite_err)?
                .ok_or_else(|| StoreError::NotFound("远控邀请码无效或已失效".into()))?;

            let (invite_id, host_node_id, kind_s, version, enabled, revoked_at) = row;
            if revoked_at.is_some() || !enabled {
                return Err(StoreError::InvalidInput("远控邀请码无效或已停用".into()));
            }
            if host_node_id == controller.node_id {
                return Err(StoreError::InvalidInput(
                    "不能使用本机的远控邀请码控制自己".into(),
                ));
            }
            let kind = ControlInviteKind::from_str_strict(&kind_s)
                .ok_or_else(|| StoreError::Storage("corrupt control invite kind".into()))?;

            let host_device = tx
                .query_row(
                    "SELECT node_id, account_id, name, legacy_device_id, os, arch, app_version,
                            capabilities_json, revoked_at, created_at, last_seen_at, machine_id,
                            mesh_ip, mesh_domain
                     FROM devices WHERE node_id = ?1",
                    params![host_node_id],
                    read_device_row,
                )
                .optional()
                .map_err(map_sqlite_err)?
                .ok_or_else(|| StoreError::NotFound("目标主机不存在".into()))?;
            if host_device.revoked_at.is_some() {
                return Err(StoreError::Forbidden("目标主机已被吊销".into()));
            }

            // Ensure target host has a live address before consuming a one-time code!
            let ep_row = tx
                .query_row(
                    "SELECT node_id, relay_url, direct_addrs_json, updated_at, expires_at
                     FROM device_endpoints WHERE node_id = ?1",
                    params![host_node_id],
                    |r| {
                        Ok((
                            r.get::<_, String>(0)?,
                            r.get::<_, String>(1)?,
                            r.get::<_, String>(2)?,
                            r.get::<_, String>(3)?,
                            r.get::<_, String>(4)?,
                        ))
                    },
                )
                .optional()
                .map_err(map_sqlite_err)?;
            let host_endpoint = match ep_row {
                Some((nid, relay_url, addrs_raw, updated_raw, exp_raw)) => {
                    let exp_dt = parse_dt(&exp_raw)?;
                    if exp_dt <= now {
                        return Err(StoreError::NotFound("目标主机当前离线，请确认主机已在线".into()));
                    }
                    let direct_addrs: Vec<SocketAddr> =
                        serde_json::from_str(&addrs_raw).unwrap_or_default();
                    DeviceEndpointRecord {
                        node_id: nid,
                        relay_url,
                        direct_addrs,
                        updated_at: parse_dt(&updated_raw)?,
                        expires_at: exp_dt,
                    }
                }
                None => {
                    return Err(StoreError::NotFound("目标主机当前离线，请确认主机已在线".into()));
                }
            };

            let mut rotated_new_version = None;
            if kind == ControlInviteKind::OneTime {
                // Atomically consume old one-time code (guarded by `revoked_at IS NULL` against races).
                let consumed = tx
                    .execute(
                        "UPDATE control_invites
                         SET revoked_at = ?2, used_count = used_count + 1, last_used_at = ?2
                         WHERE id = ?1 AND revoked_at IS NULL",
                        params![invite_id, now_str],
                    )
                    .map_err(map_sqlite_err)?;
                if consumed == 0 {
                    return Err(StoreError::Conflict("一次性远控邀请码已被使用并失效".into()));
                }

                // Immediately auto-rotate a brand-new one-time invite sealed for the host!
                let next_ver = version + 1;
                let new_code = generate_control_code(ControlInviteKind::OneTime);
                let new_hash = sha256_hex(&new_code);
                let aad = format!("control_invite:{}", ControlInviteKind::OneTime.as_str());
                let new_sealed = seal_code_for_node_id(&host_node_id, &aad, &new_code);
                let new_id = format!("ci_{}", &Uuid::new_v4().simple().to_string()[..16]);
                tx.execute(
                    "INSERT INTO control_invites
                        (id, host_node_id, kind, code_hash, code_sealed, version, enabled,
                         used_count, last_used_at, created_at, revoked_at)
                     VALUES (?1, ?2, 'one_time', ?3, ?4, ?5, 1, 0, NULL, ?6, NULL)",
                    params![new_id, host_node_id, new_hash, new_sealed, next_ver, now_str],
                )
                .map_err(map_sqlite_err)?;
                rotated_new_version = Some(next_ver);
            } else {
                // Permanent invite stays valid without rotating!
                tx.execute(
                    "UPDATE control_invites
                     SET used_count = used_count + 1, last_used_at = ?2
                     WHERE id = ?1",
                    params![invite_id, now_str],
                )
                .map_err(map_sqlite_err)?;
            }

            let session_id = format!("cs_{}", &Uuid::new_v4().simple().to_string()[..16]);
            tx.execute(
                "INSERT INTO control_sessions
                    (id, host_node_id, controller_node_id, controller_name, invite_id, invite_kind,
                     invite_version, status, created_at, expires_at, closed_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 'active', ?8, ?9, NULL)",
                params![
                    session_id,
                    host_node_id,
                    controller.node_id,
                    controller.name,
                    invite_id,
                    kind.as_str(),
                    version,
                    now_str,
                    expires_at,
                ],
            )
            .map_err(map_sqlite_err)?;

            let _ = tx.execute(
                "INSERT INTO audit_logs (actor_node_id, action, target, detail_json, created_at)
                 VALUES (?1, 'control_invite.redeem', ?2, ?3, ?4)",
                params![
                    controller.node_id,
                    host_node_id,
                    serde_json::json!({
                        "session_id": session_id,
                        "invite_kind": kind.as_str(),
                        "invite_version": version,
                    })
                    .to_string(),
                    now_str,
                ],
            );

            tx.commit().map_err(map_sqlite_err)?;

            Ok(RedeemControlInviteStoreResult {
                session: ControlSessionView {
                    session_id,
                    host_node_id,
                    controller_node_id: controller.node_id,
                    controller_name: controller.name,
                    invite_kind: kind,
                    invite_version: version,
                    status: "active".into(),
                    created_at: now_str,
                    expires_at,
                },
                host_device,
                host_endpoint,
                invite_id,
                invite_kind: kind,
                invite_version: version,
                rotated_new_version,
            })
        })
        .await
    }

    pub(super) async fn list_control_sessions_for_host_impl(
        &self,
        host_node_id: &str,
    ) -> Result<Vec<ControlSessionView>, StoreError> {
        let host_node_id = host_node_id.to_owned();
        let now_str = Utc::now().to_rfc3339();
        self.run(move |conn| {
            let mut stmt = conn
                .prepare(
                    "SELECT id, host_node_id, controller_node_id, controller_name, invite_kind,
                            invite_version, status, created_at, expires_at
                     FROM control_sessions
                     WHERE host_node_id = ?1 AND status = 'active' AND expires_at > ?2
                     ORDER BY created_at DESC
                     LIMIT 64",
                )
                .map_err(map_sqlite_err)?;
            let rows = stmt
                .query_map(params![host_node_id, now_str], read_control_session_row)
                .map_err(map_sqlite_err)?;
            let mut out = Vec::new();
            for row in rows {
                out.push(row.map_err(map_sqlite_err)?);
            }
            Ok(out)
        })
        .await
    }

    pub(super) async fn revoke_control_session_impl(
        &self,
        session_id: &str,
        actor_node_id: &str,
        now: DateTime<Utc>,
    ) -> Result<(String, String), StoreError> {
        let session_id = session_id.to_owned();
        let actor_node_id = actor_node_id.to_owned();
        let now_str = now.to_rfc3339();
        self.run(move |conn| {
            let row = conn
                .query_row(
                    "SELECT host_node_id, controller_node_id FROM control_sessions WHERE id = ?1",
                    params![session_id],
                    |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)),
                )
                .optional()
                .map_err(map_sqlite_err)?
                .ok_or_else(|| StoreError::NotFound("control session not found".into()))?;
            let (host_id, ctrl_id) = row;
            if actor_node_id != host_id && actor_node_id != ctrl_id {
                return Err(StoreError::Forbidden(
                    "not authorized to revoke this control session".into(),
                ));
            }
            conn.execute(
                "UPDATE control_sessions SET status = 'revoked', closed_at = COALESCE(closed_at, ?2) WHERE id = ?1",
                params![session_id, now_str],
            )
            .map_err(map_sqlite_err)?;
            Ok((host_id, ctrl_id))
        })
        .await
    }

    // ------------------------------------------------------------------------
    // Multi-Relay Registry (Peer-Contributed Server Hole-Punching & Relay)
    // ------------------------------------------------------------------------

    pub(super) async fn upsert_relay_node_impl(
        &self,
        owner: &DeviceRecord,
        req: &PublishRelayRequest,
        ttl_secs: i64,
        now: DateTime<Utc>,
    ) -> Result<(RelayEndpointView, Vec<String>), StoreError> {
        let raw_url = req.relay_url.trim();
        if raw_url.is_empty() || raw_url.len() > 512 {
            return Err(StoreError::InvalidInput(
                "relay_url must be 1..=512 characters".into(),
            ));
        }
        let parsed = url::Url::parse(raw_url)
            .map_err(|e| StoreError::InvalidInput(format!("invalid relay_url: {e}")))?;
        if !matches!(parsed.scheme(), "http" | "https") || parsed.host().is_none() {
            return Err(StoreError::InvalidInput(
                "relay_url must be a valid http:// or https:// URL".into(),
            ));
        }
        if !parsed.username().is_empty() || parsed.password().is_some() {
            return Err(StoreError::InvalidInput(
                "relay_url must not contain userinfo credentials".into(),
            ));
        }
        if let Some(host) = parsed.host() {
            match host {
                url::Host::Domain(d) => {
                    let low = d.trim_end_matches('.').to_ascii_lowercase();
                    if matches!(
                        low.as_str(),
                        "metadata.google.internal"
                            | "metadata.goog"
                            | "metadata"
                            | "instance-data"
                            | "0.0.0.0"
                            | "169.254.169.254"
                    ) {
                        return Err(StoreError::InvalidInput(
                            "relay_url points to a restricted host".into(),
                        ));
                    }
                }
                url::Host::Ipv4(v4) => {
                    if v4.is_unspecified()
                        || v4.is_link_local()
                        || v4.is_multicast()
                        || v4.is_broadcast()
                    {
                        return Err(StoreError::InvalidInput(
                            "relay_url points to a restricted IPv4 address".into(),
                        ));
                    }
                }
                url::Host::Ipv6(v6) => {
                    let is_link_local = (v6.segments()[0] & 0xffc0) == 0xfe80;
                    let mapped_bad = v6.to_ipv4_mapped().is_some_and(|v4| {
                        v4.is_unspecified()
                            || v4.is_link_local()
                            || v4.is_multicast()
                            || v4.is_broadcast()
                    });
                    if v6.is_unspecified() || v6.is_multicast() || is_link_local || mapped_bad {
                        return Err(StoreError::InvalidInput(
                            "relay_url points to a restricted IPv6 address".into(),
                        ));
                    }
                }
            }
        }
        let clean_url = parsed.as_str().trim_end_matches('/').to_owned();
        let quic_port = req.quic_port.filter(|&p| p > 0);
        let cert_b64 = req
            .quic_cert_der_b64
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty() && s.len() <= 16_384)
            .map(str::to_owned);
        let scope = req.scope;
        let region: String = req.region.trim().chars().take(64).collect();
        let now_str = now.to_rfc3339();
        let exp_str = (now + Duration::seconds(ttl_secs.clamp(60, 3600))).to_rfc3339();
        let owner = owner.clone();

        self.run(move |conn| {
            if scope == RelayScope::Group {
                // Allow group relay publication only for mesh group owners/admins or members of
                // Hub-managed bootstrap fleet groups (prevents invited low-privilege members of
                // another user's private group from injecting rogue relays).
                let allowed: Option<i64> = conn
                    .query_row(
                        "SELECT 1
                         FROM mesh_group_members m
                         JOIN mesh_groups g ON g.id = m.group_id
                         WHERE m.node_id = ?1
                           AND g.dissolved_at IS NULL
                           AND (
                               m.role IN ('owner', 'admin')
                               OR (g.owner_node_id IS NULL AND g.owner_account_id IS NULL)
                           )
                         LIMIT 1",
                        params![owner.node_id],
                        |r| r.get(0),
                    )
                    .optional()
                    .map_err(map_sqlite_err)?;
                if allowed.is_none() {
                    return Err(StoreError::Forbidden(
                        "only mesh group owner/admin can publish a group-scoped relay".into(),
                    ));
                }
            }
            // Check whether an existing live row already holds the exact same relay descriptor.
            // Pure TTL heartbeat refreshes do not change the RelayMap and should not broadcast
            // `relay_published` bells to every mobile/desktop node every 30–90 seconds.
            let prev: Option<(String, Option<i64>, Option<String>, String, String, String)> = conn
                .query_row(
                    "SELECT relay_url, quic_port, quic_cert_der_b64, scope, region, expires_at
                     FROM relay_nodes WHERE node_id = ?1",
                    params![owner.node_id],
                    |r| {
                        Ok((
                            r.get(0)?,
                            r.get(1)?,
                            r.get(2)?,
                            r.get(3)?,
                            r.get(4)?,
                            r.get(5)?,
                        ))
                    },
                )
                .optional()
                .map_err(map_sqlite_err)?;

            let unchanged_live = prev.as_ref().is_some_and(
                |(p_url, p_port, p_cert, p_scope, p_region, p_exp)| {
                    p_exp.as_str() > now_str.as_str()
                        && p_url == &clean_url
                        && *p_port == quic_port.map(i64::from)
                        && p_cert == &cert_b64
                        && p_scope == scope.as_str()
                        && p_region == &region
                },
            );

            conn.execute(
                "INSERT INTO relay_nodes
                    (node_id, relay_url, quic_port, quic_cert_der_b64, scope, region, updated_at, expires_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
                 ON CONFLICT(node_id) DO UPDATE SET
                    relay_url = excluded.relay_url,
                    quic_port = excluded.quic_port,
                    quic_cert_der_b64 = excluded.quic_cert_der_b64,
                    scope = excluded.scope,
                    region = excluded.region,
                    updated_at = excluded.updated_at,
                    expires_at = excluded.expires_at",
                params![
                    owner.node_id,
                    clean_url,
                    quic_port.map(i64::from),
                    cert_b64,
                    scope.as_str(),
                    region,
                    now_str,
                    exp_str,
                ],
            )
            .map_err(map_sqlite_err)?;

            let notify_peers = if unchanged_live {
                Vec::new()
            } else {
                collect_relay_notify_targets_sync(conn, &owner, scope)?
            };
            let view = RelayEndpointView {
                node_id: owner.node_id,
                name: owner.name,
                relay_url: clean_url,
                quic_port,
                quic_cert_der_b64: cert_b64,
                scope,
                region,
                updated_at: now_str,
                expires_at: exp_str,
            };
            Ok((view, notify_peers))
        })
        .await
    }

    pub(super) async fn delete_relay_node_impl(
        &self,
        owner: &DeviceRecord,
        _now: DateTime<Utc>,
    ) -> Result<Vec<String>, StoreError> {
        let owner = owner.clone();
        self.run(move |conn| {
            let existing_scope: Option<String> = conn
                .query_row(
                    "SELECT scope FROM relay_nodes WHERE node_id = ?1",
                    params![owner.node_id],
                    |r| r.get(0),
                )
                .optional()
                .map_err(map_sqlite_err)?;
            conn.execute(
                "DELETE FROM relay_nodes WHERE node_id = ?1",
                params![owner.node_id],
            )
            .map_err(map_sqlite_err)?;
            let scope = existing_scope
                .as_deref()
                .map(RelayScope::from_str_lossy)
                .unwrap_or(RelayScope::Group);
            collect_relay_notify_targets_sync(conn, &owner, scope)
        })
        .await
    }

    pub(super) async fn list_visible_relays_for_node_impl(
        &self,
        requester: &DeviceRecord,
        now: DateTime<Utc>,
    ) -> Result<Vec<RelayEndpointView>, StoreError> {
        let requester = requester.clone();
        let now_str = now.to_rfc3339();
        self.run(move |conn| {
            let mut stmt = conn
                .prepare(
                    "SELECT DISTINCT r.node_id, d.name, r.relay_url, r.quic_port,
                            r.quic_cert_der_b64, r.scope, r.region, r.updated_at, r.expires_at
                     FROM relay_nodes r
                     JOIN devices d ON d.node_id = r.node_id
                     WHERE d.revoked_at IS NULL
                       AND r.expires_at > ?1
                       AND (
                           r.scope = 'global'
                           OR r.node_id = ?2
                           OR d.account_id = ?3
                           OR EXISTS (
                               SELECT 1
                               FROM mesh_group_members m1
                               JOIN mesh_group_members m2 ON m2.group_id = m1.group_id
                               JOIN mesh_groups g ON g.id = m1.group_id
                               WHERE m1.node_id = ?2
                                 AND m2.node_id = r.node_id
                                 AND g.dissolved_at IS NULL
                           )
                       )
                     ORDER BY CASE r.scope WHEN 'global' THEN 0 ELSE 1 END ASC, r.updated_at DESC",
                )
                .map_err(map_sqlite_err)?;
            let rows = stmt
                .query_map(
                    params![now_str, requester.node_id, requester.account_id],
                    read_relay_endpoint_row,
                )
                .map_err(map_sqlite_err)?;
            let mut out = Vec::new();
            for row in rows {
                out.push(row.map_err(map_sqlite_err)?);
            }
            Ok(out)
        })
        .await
    }

    pub(super) async fn list_global_relays_impl(
        &self,
        now: DateTime<Utc>,
    ) -> Result<Vec<RelayEndpointView>, StoreError> {
        let now_str = now.to_rfc3339();
        self.run(move |conn| {
            let mut stmt = conn
                .prepare(
                    "SELECT r.node_id, d.name, r.relay_url, r.quic_port,
                            r.quic_cert_der_b64, r.scope, r.region, r.updated_at, r.expires_at
                     FROM relay_nodes r
                     JOIN devices d ON d.node_id = r.node_id
                     WHERE d.revoked_at IS NULL
                       AND r.scope = 'global'
                       AND r.expires_at > ?1
                     ORDER BY r.updated_at DESC",
                )
                .map_err(map_sqlite_err)?;
            let rows = stmt
                .query_map(params![now_str], read_relay_endpoint_row)
                .map_err(map_sqlite_err)?;
            let mut out = Vec::new();
            for row in rows {
                out.push(row.map_err(map_sqlite_err)?);
            }
            Ok(out)
        })
        .await
    }
}

fn read_relay_endpoint_row(r: &rusqlite::Row<'_>) -> Result<RelayEndpointView, rusqlite::Error> {
    let qport_i: Option<i64> = r.get(3)?;
    let scope_s: String = r.get(5)?;
    Ok(RelayEndpointView {
        node_id: r.get(0)?,
        name: r.get(1)?,
        relay_url: r.get(2)?,
        quic_port: qport_i.and_then(|v| u16::try_from(v).ok()).filter(|&p| p > 0),
        quic_cert_der_b64: r.get(4)?,
        scope: RelayScope::from_str_lossy(&scope_s),
        region: r.get(6)?,
        updated_at: r.get(7)?,
        expires_at: r.get(8)?,
    })
}

fn collect_relay_notify_targets_sync(
    conn: &Connection,
    owner: &DeviceRecord,
    scope: RelayScope,
) -> Result<Vec<String>, StoreError> {
    if scope == RelayScope::Global {
        let mut stmt = conn
            .prepare("SELECT node_id FROM devices WHERE revoked_at IS NULL AND node_id != ?1")
            .map_err(map_sqlite_err)?;
        let rows = stmt
            .query_map(params![owner.node_id], |r| r.get::<_, String>(0))
            .map_err(map_sqlite_err)?;
        return rows
            .collect::<Result<Vec<_>, _>>()
            .map_err(map_sqlite_err);
    }

    let mut stmt = conn
        .prepare(
            "SELECT DISTINCT d.node_id
             FROM devices d
             WHERE d.revoked_at IS NULL
               AND d.node_id != ?1
               AND (
                   d.account_id = ?2
                   OR EXISTS (
                       SELECT 1
                       FROM mesh_group_members m1
                       JOIN mesh_group_members m2 ON m2.group_id = m1.group_id
                       JOIN mesh_groups g ON g.id = m1.group_id
                       WHERE m1.node_id = ?1
                         AND m2.node_id = d.node_id
                         AND g.dissolved_at IS NULL
                   )
               )",
        )
        .map_err(map_sqlite_err)?;
    let rows = stmt
        .query_map(params![owner.node_id, owner.account_id], |r| {
            r.get::<_, String>(0)
        })
        .map_err(map_sqlite_err)?;
    rows.collect::<Result<Vec<_>, _>>()
        .map_err(map_sqlite_err)
}

pub(super) fn generate_mesh_group_code_pub() -> String {
    generate_mesh_group_code()
}

pub(super) fn seal_code_for_hub_pub(
    hub_sk: Option<&SecretKey>,
    aad: &str,
    code: &str,
) -> Option<String> {
    seal_code_for_hub(hub_sk, aad, code)
}

pub(super) fn collect_group_member_node_ids_sync(
    conn: &Connection,
    group_id: &str,
) -> Result<Vec<String>, StoreError> {
    let mut stmt = conn
        .prepare("SELECT node_id FROM mesh_group_members WHERE group_id = ?1")
        .map_err(map_sqlite_err)?;
    let rows = stmt
        .query_map(params![group_id], |r| r.get::<_, String>(0))
        .map_err(map_sqlite_err)?;
    rows.collect::<Result<Vec<_>, _>>()
        .map_err(map_sqlite_err)
}

pub(super) fn collect_relay_notify_targets_by_node_sync(
    conn: &Connection,
    node_id: &str,
    scope: RelayScope,
) -> Result<Vec<String>, StoreError> {
    if scope == RelayScope::Global {
        let mut stmt = conn
            .prepare("SELECT node_id FROM devices WHERE revoked_at IS NULL AND node_id != ?1")
            .map_err(map_sqlite_err)?;
        let rows = stmt
            .query_map(params![node_id], |r| r.get::<_, String>(0))
            .map_err(map_sqlite_err)?;
        return rows
            .collect::<Result<Vec<_>, _>>()
            .map_err(map_sqlite_err);
    }
    let account_id: Option<String> = conn
        .query_row(
            "SELECT account_id FROM devices WHERE node_id = ?1",
            params![node_id],
            |r| r.get(0),
        )
        .optional()
        .map_err(map_sqlite_err)?;
    let acc = account_id.unwrap_or_default();
    let mut stmt = conn
        .prepare(
            "SELECT DISTINCT d.node_id
             FROM devices d
             WHERE d.revoked_at IS NULL
               AND d.node_id != ?1
               AND (
                   (d.account_id = ?2 AND ?2 != '')
                   OR EXISTS (
                       SELECT 1
                       FROM mesh_group_members m1
                       JOIN mesh_group_members m2 ON m2.group_id = m1.group_id
                       JOIN mesh_groups g ON g.id = m1.group_id
                       WHERE m1.node_id = ?1
                         AND m2.node_id = d.node_id
                         AND g.dissolved_at IS NULL
                   )
               )",
        )
        .map_err(map_sqlite_err)?;
    let rows = stmt
        .query_map(params![node_id, acc], |r| r.get::<_, String>(0))
        .map_err(map_sqlite_err)?;
    rows.collect::<Result<Vec<_>, _>>()
        .map_err(map_sqlite_err)
}
