use std::collections::HashMap;

use astmora_mesh::proto::{DeviceCapabilitiesDto, MeshGroupInviteView, RelayScope};
use chrono::{DateTime, Utc};
use rusqlite::{params, OptionalExtension};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::auth::sha256_hex;

use super::{
    sqlite::{map_sqlite_err, parse_endpoint_addrs_json, SqliteHubStore},
    sqlite_mesh_groups::{
        collect_group_member_node_ids_sync, collect_relay_notify_targets_by_node_sync,
        generate_mesh_group_code_pub, seal_code_for_hub_pub,
    },
    StoreError,
};

fn caps_advertise_exit(caps: &DeviceCapabilitiesDto) -> bool {
    caps.extra
        .get("advertise_exit")
        .and_then(|v| v.as_bool())
        .unwrap_or(false)
}

fn caps_allow_jump_lan(caps: &DeviceCapabilitiesDto) -> bool {
    caps.extra
        .get("allow_jump_lan")
        .and_then(|v| v.as_bool())
        .unwrap_or(false)
}

fn caps_advertise_routes(caps: &DeviceCapabilitiesDto) -> Vec<String> {
    caps.extra
        .get("advertise_routes")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|item| item.as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default()
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AdminAccountView {
    pub id: String,
    pub handle: String,
    pub auth_kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub email: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_name: Option<String>,
    pub created_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub disabled_at: Option<String>,
    pub device_count: usize,
    pub online_device_count: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_group_id: Option<String>,
    #[serde(default)]
    pub plan_id: String,
    #[serde(default)]
    pub subscription_status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subscription_period_end: Option<String>,
    #[serde(default)]
    pub credits_balance: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AdminDeviceGroupRef {
    pub id: String,
    pub name: String,
    pub role: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AdminDeviceView {
    pub node_id: String,
    pub name: String,
    pub account_id: String,
    pub account_handle: String,
    pub account_auth_kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mesh_ip: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mesh_domain: Option<String>,
    pub os: String,
    pub arch: String,
    pub app_version: String,
    pub online: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relay_url: Option<String>,
    #[serde(default)]
    pub direct_addrs: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub endpoint_expires_at: Option<String>,
    pub advertise_exit: bool,
    #[serde(default)]
    pub advertise_routes: Vec<String>,
    pub allow_jump_lan: bool,
    #[serde(default)]
    pub hubnet_allow_inbound: bool,
    pub is_relay: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relay_scope: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relay_region: Option<String>,
    #[serde(default)]
    pub groups: Vec<AdminDeviceGroupRef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revoked_at: Option<String>,
    pub created_at: String,
    pub last_seen_at: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AdminRelayView {
    pub node_id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mesh_ip: Option<String>,
    pub relay_url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quic_port: Option<u16>,
    pub scope: String,
    pub region: String,
    pub updated_at: String,
    pub expires_at: String,
    pub online: bool,
    pub advertise_exit: bool,
    pub is_builtin: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AdminControlSessionView {
    pub id: String,
    pub host_node_id: String,
    pub host_name: String,
    pub controller_node_id: String,
    pub controller_name: String,
    pub invite_kind: String,
    pub status: String,
    pub created_at: String,
    pub expires_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub closed_at: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AdminAuditLogView {
    pub id: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub actor_node_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub actor_name: Option<String>,
    pub action: String,
    pub target: String,
    pub detail_json: String,
    pub created_at: String,
}

impl SqliteHubStore {
    pub(super) async fn admin_list_accounts_impl(
        &self,
        now: DateTime<Utc>,
    ) -> Result<Vec<AdminAccountView>, StoreError> {
        let now_str = now.to_rfc3339();
        self.run(move |conn| {
            let mut stmt = conn
                .prepare(
                    "SELECT a.id, a.handle, a.auth_kind, a.email, a.display_name, a.created_at, a.disabled_at,
                            (SELECT COUNT(*) FROM devices d
                             WHERE d.account_id = a.id AND d.revoked_at IS NULL) AS dev_cnt,
                            (SELECT COUNT(*) FROM devices d
                             JOIN device_endpoints e ON e.node_id = d.node_id
                             WHERE d.account_id = a.id AND d.revoked_at IS NULL
                               AND e.expires_at > ?1) AS online_cnt,
                            (SELECT g.id FROM mesh_groups g
                             WHERE g.owner_account_id = a.id AND g.is_account_default = 1
                               AND g.dissolved_at IS NULL
                             LIMIT 1) AS def_grp,
                            COALESCE((SELECT s.plan_id FROM account_subscriptions s WHERE s.account_id = a.id), 'free') AS plan_id,
                            COALESCE((SELECT s.status FROM account_subscriptions s WHERE s.account_id = a.id), 'active') AS sub_status,
                            (SELECT s.current_period_end FROM account_subscriptions s WHERE s.account_id = a.id) AS sub_end,
                            COALESCE((SELECT SUM(delta) FROM billing_credit_ledger l WHERE l.account_id = a.id), 0) AS credits_bal
                     FROM accounts a
                     WHERE a.auth_kind != 'system'
                     ORDER BY CASE a.auth_kind WHEN 'password' THEN 0 ELSE 1 END ASC,
                              a.created_at DESC",
                )
                .map_err(map_sqlite_err)?;
            let rows = stmt
                .query_map(params![now_str], |r| {
                    let dev_cnt: i64 = r.get(7)?;
                    let online_cnt: i64 = r.get(8)?;
                    Ok(AdminAccountView {
                        id: r.get(0)?,
                        handle: r.get(1)?,
                        auth_kind: r.get(2)?,
                        email: r.get(3)?,
                        display_name: r.get(4)?,
                        created_at: r.get(5)?,
                        disabled_at: r.get(6)?,
                        device_count: dev_cnt.max(0) as usize,
                        online_device_count: online_cnt.max(0) as usize,
                        default_group_id: r.get(9)?,
                        plan_id: r.get(10)?,
                        subscription_status: r.get(11)?,
                        subscription_period_end: r.get(12)?,
                        credits_balance: r.get(13)?,
                    })
                })
                .map_err(map_sqlite_err)?;
            let mut out = Vec::new();
            for r in rows {
                out.push(r.map_err(map_sqlite_err)?);
            }
            Ok(out)
        })
        .await
    }

    pub(super) async fn admin_set_account_disabled_impl(
        &self,
        account_id: &str,
        disabled: bool,
        now: DateTime<Utc>,
    ) -> Result<(AdminAccountView, Vec<String>), StoreError> {
        let account_id = account_id.trim().to_owned();
        let now_str = now.to_rfc3339();
        self.run(move |conn| {
            let tx = conn.transaction().map_err(map_sqlite_err)?;
            let exists: Option<i64> = tx
                .query_row(
                    "SELECT 1 FROM accounts WHERE id = ?1",
                    params![account_id],
                    |r| r.get(0),
                )
                .optional()
                .map_err(map_sqlite_err)?;
            if exists.is_none() {
                return Err(StoreError::NotFound("account not found".into()));
            }
            let disabled_val = if disabled {
                Some(now_str.clone())
            } else {
                None
            };
            tx.execute(
                "UPDATE accounts SET disabled_at = ?2 WHERE id = ?1",
                params![account_id, disabled_val],
            )
            .map_err(map_sqlite_err)?;
            if disabled {
                tx.execute(
                    "DELETE FROM account_sessions WHERE account_id = ?1",
                    params![account_id],
                )
                .map_err(map_sqlite_err)?;
            }

            let affected_nodes: Vec<String> = {
                let mut nstmt = tx
                    .prepare("SELECT node_id FROM devices WHERE account_id = ?1")
                    .map_err(map_sqlite_err)?;
                let rows = nstmt
                    .query_map(params![account_id], |r| r.get::<_, String>(0))
                    .map_err(map_sqlite_err)?;
                let mut ids = Vec::new();
                for r in rows {
                    ids.push(r.map_err(map_sqlite_err)?);
                }
                ids
            };

            let view = tx
                .query_row(
                    "SELECT a.id, a.handle, a.auth_kind, a.email, a.display_name, a.created_at, a.disabled_at,
                            (SELECT COUNT(*) FROM devices d
                             WHERE d.account_id = a.id AND d.revoked_at IS NULL),
                            (SELECT COUNT(*) FROM devices d
                             JOIN device_endpoints e ON e.node_id = d.node_id
                             WHERE d.account_id = a.id AND d.revoked_at IS NULL
                               AND e.expires_at > ?2),
                            (SELECT g.id FROM mesh_groups g
                             WHERE g.owner_account_id = a.id AND g.is_account_default = 1
                               AND g.dissolved_at IS NULL
                             LIMIT 1),
                            COALESCE((SELECT s.plan_id FROM account_subscriptions s WHERE s.account_id = a.id), 'free'),
                            COALESCE((SELECT s.status FROM account_subscriptions s WHERE s.account_id = a.id), 'active'),
                            (SELECT s.current_period_end FROM account_subscriptions s WHERE s.account_id = a.id),
                            COALESCE((SELECT SUM(delta) FROM billing_credit_ledger l WHERE l.account_id = a.id), 0)
                     FROM accounts a WHERE a.id = ?1",
                    params![account_id, now_str],
                    |r| {
                        let dev_cnt: i64 = r.get(7)?;
                        let online_cnt: i64 = r.get(8)?;
                        Ok(AdminAccountView {
                            id: r.get(0)?,
                            handle: r.get(1)?,
                            auth_kind: r.get(2)?,
                            email: r.get(3)?,
                            display_name: r.get(4)?,
                            created_at: r.get(5)?,
                            disabled_at: r.get(6)?,
                            device_count: dev_cnt.max(0) as usize,
                            online_device_count: online_cnt.max(0) as usize,
                            default_group_id: r.get(9)?,
                            plan_id: r.get(10)?,
                            subscription_status: r.get(11)?,
                            subscription_period_end: r.get(12)?,
                            credits_balance: r.get(13)?,
                        })
                    },
                )
                .map_err(map_sqlite_err)?;
            tx.commit().map_err(map_sqlite_err)?;
            Ok((view, affected_nodes))
        })
        .await
    }

    pub(super) async fn admin_list_devices_impl(
        &self,
        now: DateTime<Utc>,
    ) -> Result<Vec<AdminDeviceView>, StoreError> {
        let now_str = now.to_rfc3339();
        self.run(move |conn| {
            // Load group memberships map: node_id -> Vec<AdminDeviceGroupRef>
            let mut groups_by_node: HashMap<String, Vec<AdminDeviceGroupRef>> = HashMap::new();
            {
                let mut gstmt = conn
                    .prepare(
                        "SELECT m.node_id, g.id, g.name, m.role
                         FROM mesh_group_members m
                         JOIN mesh_groups g ON g.id = m.group_id
                         WHERE g.dissolved_at IS NULL
                         ORDER BY g.name ASC",
                    )
                    .map_err(map_sqlite_err)?;
                let grows = gstmt
                    .query_map([], |r| {
                        Ok((
                            r.get::<_, String>(0)?,
                            AdminDeviceGroupRef {
                                id: r.get(1)?,
                                name: r.get(2)?,
                                role: r.get(3)?,
                            },
                        ))
                    })
                    .map_err(map_sqlite_err)?;
                for row in grows {
                    let (nid, gref) = row.map_err(map_sqlite_err)?;
                    groups_by_node.entry(nid).or_default().push(gref);
                }
            }

            let mut stmt = conn
                .prepare(
                    "SELECT d.node_id, d.name, d.account_id,
                            COALESCE(a.handle, ''), COALESCE(a.auth_kind, ''),
                            d.mesh_ip, d.os, d.arch, d.app_version, d.capabilities_json,
                            d.revoked_at, d.created_at, d.last_seen_at,
                            e.relay_url, e.direct_addrs_json, e.expires_at,
                            r.scope, r.region, r.expires_at, d.mesh_domain
                     FROM devices d
                     LEFT JOIN accounts a ON a.id = d.account_id
                     LEFT JOIN device_endpoints e ON e.node_id = d.node_id
                     LEFT JOIN relay_nodes r ON r.node_id = d.node_id
                     WHERE COALESCE(a.auth_kind, '') != 'system'
                     ORDER BY
                        CASE WHEN d.revoked_at IS NULL AND e.expires_at > ?1 THEN 0
                             WHEN d.revoked_at IS NULL THEN 1
                             ELSE 2 END ASC,
                        d.last_seen_at DESC",
                )
                .map_err(map_sqlite_err)?;

            let rows = stmt
                .query_map(params![now_str], |r| {
                    let node_id: String = r.get(0)?;
                    let caps_raw: String = r.get(9)?;
                    let revoked_at: Option<String> = r.get(10)?;
                    let relay_url: Option<String> = r.get(13)?;
                    let direct_json: Option<String> = r.get(14)?;
                    let ep_expires: Option<String> = r.get(15)?;
                    let r_scope: Option<String> = r.get(16)?;
                    let r_region: Option<String> = r.get(17)?;
                    let r_expires: Option<String> = r.get(18)?;

                    let caps: DeviceCapabilitiesDto =
                        serde_json::from_str(&caps_raw).unwrap_or_default();
                    let online = revoked_at.is_none()
                        && ep_expires
                            .as_deref()
                            .is_some_and(|exp| exp > now_str.as_str());
                    let is_relay = r_scope.is_some()
                        && r_expires
                            .as_deref()
                            .is_some_and(|exp| exp > now_str.as_str());
                    let direct_addrs = parse_endpoint_addrs_json(direct_json, true)
                        .into_iter()
                        .map(|sa| sa.to_string())
                        .collect::<Vec<_>>();

                    Ok(AdminDeviceView {
                        node_id,
                        name: r.get(1)?,
                        account_id: r.get(2)?,
                        account_handle: r.get(3)?,
                        account_auth_kind: r.get(4)?,
                        mesh_ip: r.get(5)?,
                        mesh_domain: r.get(19)?,
                        os: r.get(6)?,
                        arch: r.get(7)?,
                        app_version: r.get(8)?,
                        online,
                        relay_url,
                        direct_addrs,
                        endpoint_expires_at: ep_expires,
                        advertise_exit: caps_advertise_exit(&caps),
                        advertise_routes: caps_advertise_routes(&caps),
                        allow_jump_lan: caps_allow_jump_lan(&caps),
                        hubnet_allow_inbound: astmora_mesh::proto::capabilities_hubnet_allow_inbound(&caps),
                        is_relay,
                        relay_scope: if is_relay { r_scope } else { None },
                        relay_region: if is_relay { r_region } else { None },
                        groups: Vec::new(),
                        revoked_at,
                        created_at: r.get(11)?,
                        last_seen_at: r.get(12)?,
                    })
                })
                .map_err(map_sqlite_err)?;

            let mut out = Vec::new();
            for row in rows {
                let mut item = row.map_err(map_sqlite_err)?;
                if let Some(gs) = groups_by_node.remove(&item.node_id) {
                    item.groups = gs;
                }
                out.push(item);
            }
            Ok(out)
        })
        .await
    }

    pub(super) async fn admin_revoke_device_impl(
        &self,
        node_id: &str,
        now: DateTime<Utc>,
    ) -> Result<(Vec<String>, bool), StoreError> {
        let node_id = node_id.trim().to_owned();
        let now_str = now.to_rfc3339();
        self.run(move |conn| {
            let tx = conn.transaction().map_err(map_sqlite_err)?;
            let exists: Option<i64> = tx
                .query_row(
                    "SELECT 1 FROM devices WHERE node_id = ?1",
                    params![node_id],
                    |r| r.get(0),
                )
                .optional()
                .map_err(map_sqlite_err)?;
            if exists.is_none() {
                return Err(StoreError::NotFound("device not found".into()));
            }
            let relay_scope: Option<String> = tx
                .query_row(
                    "SELECT scope FROM relay_nodes WHERE node_id = ?1",
                    params![node_id],
                    |r| r.get(0),
                )
                .optional()
                .map_err(map_sqlite_err)?;

            let relay_peers = if let Some(ref sc) = relay_scope {
                collect_relay_notify_targets_by_node_sync(&tx, &node_id, RelayScope::from_str_lossy(sc))?
            } else {
                Vec::new()
            };

            tx.execute(
                "UPDATE devices SET revoked_at = ?2, mesh_ip = NULL WHERE node_id = ?1",
                params![node_id, now_str],
            )
            .map_err(map_sqlite_err)?;
            tx.execute(
                "DELETE FROM device_endpoints WHERE node_id = ?1",
                params![node_id],
            )
            .map_err(map_sqlite_err)?;
            tx.execute(
                "DELETE FROM relay_nodes WHERE node_id = ?1",
                params![node_id],
            )
            .map_err(map_sqlite_err)?;
            tx.execute(
                "UPDATE peer_grants SET revoked_at = COALESCE(revoked_at, ?2)
                 WHERE owner_node_id = ?1 OR peer_node_id = ?1",
                params![node_id, now_str],
            )
            .map_err(map_sqlite_err)?;
            tx.execute(
                "UPDATE control_sessions
                 SET status = 'revoked', closed_at = COALESCE(closed_at, ?2)
                 WHERE (host_node_id = ?1 OR controller_node_id = ?1) AND status = 'active'",
                params![node_id, now_str],
            )
            .map_err(map_sqlite_err)?;
            tx.commit().map_err(map_sqlite_err)?;
            Ok((relay_peers, relay_scope.is_some()))
        })
        .await
    }

    pub(super) async fn admin_restore_device_impl(
        &self,
        node_id: &str,
    ) -> Result<(), StoreError> {
        let node_id = node_id.trim().to_owned();
        self.run(move |conn| {
            let tx = conn.transaction().map_err(map_sqlite_err)?;
            let updated = tx
                .execute(
                    "UPDATE devices SET revoked_at = NULL WHERE node_id = ?1",
                    params![node_id],
                )
                .map_err(map_sqlite_err)?;
            if updated == 0 {
                return Err(StoreError::NotFound("device not found".into()));
            }
            let cur_ip: Option<String> = tx
                .query_row(
                    "SELECT mesh_ip FROM devices WHERE node_id = ?1",
                    params![node_id],
                    |r| r.get(0),
                )
                .optional()
                .map_err(map_sqlite_err)?
                .flatten();
            if cur_ip.as_deref().map(str::trim).unwrap_or("").is_empty() {
                let ip = super::sqlite::allocate_next_mesh_ip_sync(&tx)?;
                tx.execute(
                    "UPDATE devices SET mesh_ip = ?2 WHERE node_id = ?1",
                    params![node_id, ip],
                )
                .map_err(map_sqlite_err)?;
            }
            tx.commit().map_err(map_sqlite_err)?;
            Ok(())
        })
        .await
    }

    pub(super) async fn admin_delete_device_impl(
        &self,
        node_id: &str,
    ) -> Result<(Vec<(String, Vec<String>)>, Vec<String>), StoreError> {
        let node_id = node_id.trim().to_owned();
        self.run(move |conn| {
            let tx = conn.transaction().map_err(map_sqlite_err)?;
            let exists: Option<i64> = tx
                .query_row(
                    "SELECT 1 FROM devices WHERE node_id = ?1",
                    params![node_id],
                    |r| r.get(0),
                )
                .optional()
                .map_err(map_sqlite_err)?;
            if exists.is_none() {
                return Err(StoreError::NotFound("device not found".into()));
            }

            // Collect affected mesh groups & relay peers before deleting.
            let group_ids: Vec<String> = {
                let mut gstmt = tx
                    .prepare("SELECT group_id FROM mesh_group_members WHERE node_id = ?1")
                    .map_err(map_sqlite_err)?;
                let rows = gstmt
                    .query_map(params![node_id], |r| r.get::<_, String>(0))
                    .map_err(map_sqlite_err)?;
                let mut out = Vec::new();
                for r in rows {
                    out.push(r.map_err(map_sqlite_err)?);
                }
                out
            };
            let mut affected_groups: Vec<(String, Vec<String>)> = Vec::new();
            for gid in &group_ids {
                let mut members = collect_group_member_node_ids_sync(&tx, gid)?;
                members.retain(|m| m != &node_id);
                affected_groups.push((gid.clone(), members));
            }

            let relay_scope: Option<String> = tx
                .query_row(
                    "SELECT scope FROM relay_nodes WHERE node_id = ?1",
                    params![node_id],
                    |r| r.get(0),
                )
                .optional()
                .map_err(map_sqlite_err)?;
            let relay_peers = if let Some(ref sc) = relay_scope {
                collect_relay_notify_targets_by_node_sync(&tx, &node_id, RelayScope::from_str_lossy(sc))?
            } else {
                Vec::new()
            };

            // Handle chat groups owned by this device so DELETE FROM devices never hits
            // `groups.owner_node_id REFERENCES devices(node_id)` FK constraint failure.
            let owned_chat_groups: Vec<String> = {
                let mut cg_stmt = tx
                    .prepare("SELECT id FROM groups WHERE owner_node_id = ?1")
                    .map_err(map_sqlite_err)?;
                let rows = cg_stmt
                    .query_map(params![node_id], |r| r.get::<_, String>(0))
                    .map_err(map_sqlite_err)?;
                let mut out = Vec::new();
                for r in rows {
                    out.push(r.map_err(map_sqlite_err)?);
                }
                out
            };
            let now_str = Utc::now().to_rfc3339();
            for chat_gid in owned_chat_groups {
                let next_owner: Option<(String, String)> = tx
                    .query_row(
                        "SELECT gm.node_id, d.account_id
                         FROM group_members gm
                         JOIN devices d ON d.node_id = gm.node_id
                         WHERE gm.group_id = ?1
                           AND gm.node_id != ?2
                           AND d.revoked_at IS NULL
                         ORDER BY CASE gm.role WHEN 'admin' THEN 0 ELSE 1 END ASC,
                                  gm.joined_at ASC
                         LIMIT 1",
                        params![chat_gid, node_id],
                        |r| Ok((r.get(0)?, r.get(1)?)),
                    )
                    .optional()
                    .map_err(map_sqlite_err)?;
                if let Some((new_owner_node, new_owner_acct)) = next_owner {
                    tx.execute(
                        "UPDATE groups
                         SET owner_node_id = ?2, owner_account_id = ?3, updated_at = ?4
                         WHERE id = ?1",
                        params![chat_gid, new_owner_node, new_owner_acct, now_str],
                    )
                    .map_err(map_sqlite_err)?;
                    tx.execute(
                        "UPDATE group_members SET role = 'owner'
                         WHERE group_id = ?1 AND node_id = ?2",
                        params![chat_gid, new_owner_node],
                    )
                    .map_err(map_sqlite_err)?;
                } else {
                    tx.execute("DELETE FROM groups WHERE id = ?1", params![chat_gid])
                        .map_err(map_sqlite_err)?;
                }
            }

            // Null out nullable references before DELETE CASCADE cleans child rows.
            tx.execute(
                "UPDATE mesh_groups SET owner_node_id = NULL WHERE owner_node_id = ?1",
                params![node_id],
            )
            .map_err(map_sqlite_err)?;
            tx.execute(
                "DELETE FROM devices WHERE node_id = ?1",
                params![node_id],
            )
            .map_err(map_sqlite_err)?;
            tx.commit().map_err(map_sqlite_err)?;
            Ok((affected_groups, relay_peers))
        })
        .await
    }

    pub(super) async fn admin_list_relays_impl(
        &self,
        now: DateTime<Utc>,
    ) -> Result<Vec<AdminRelayView>, StoreError> {
        let now_str = now.to_rfc3339();
        self.run(move |conn| {
            let mut stmt = conn
                .prepare(
                    "SELECT r.node_id, COALESCE(d.name, r.node_id), d.mesh_ip,
                            r.relay_url, r.quic_port, r.scope, r.region,
                            r.updated_at, r.expires_at, d.revoked_at,
                            COALESCE(d.capabilities_json, '{}')
                     FROM relay_nodes r
                     LEFT JOIN devices d ON d.node_id = r.node_id
                     ORDER BY CASE r.scope WHEN 'global' THEN 0 ELSE 1 END ASC, r.updated_at DESC",
                )
                .map_err(map_sqlite_err)?;
            let rows = stmt
                .query_map([], |r| {
                    let qport_i: Option<i64> = r.get(4)?;
                    let expires_at: String = r.get(8)?;
                    let revoked_at: Option<String> = r.get(9)?;
                    let caps_raw: String = r.get(10)?;
                    let caps: DeviceCapabilitiesDto =
                        serde_json::from_str(&caps_raw).unwrap_or_default();
                    let online = revoked_at.is_none() && expires_at.as_str() > now_str.as_str();
                    Ok(AdminRelayView {
                        node_id: r.get(0)?,
                        name: r.get(1)?,
                        mesh_ip: r.get(2)?,
                        relay_url: r.get(3)?,
                        quic_port: qport_i
                            .and_then(|v| u16::try_from(v).ok())
                            .filter(|&p| p > 0),
                        scope: r.get(5)?,
                        region: r.get(6)?,
                        updated_at: r.get(7)?,
                        expires_at,
                        online,
                        advertise_exit: caps_advertise_exit(&caps),
                        is_builtin: false,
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

    pub(super) async fn admin_evict_relay_impl(
        &self,
        node_id: &str,
    ) -> Result<Vec<String>, StoreError> {
        let node_id = node_id.trim().to_owned();
        self.run(move |conn| {
            let scope_opt: Option<String> = conn
                .query_row(
                    "SELECT scope FROM relay_nodes WHERE node_id = ?1",
                    params![node_id],
                    |r| r.get(0),
                )
                .optional()
                .map_err(map_sqlite_err)?;
            let Some(scope_s) = scope_opt else {
                return Err(StoreError::NotFound("relay node not found".into()));
            };
            let peers = collect_relay_notify_targets_by_node_sync(
                conn,
                &node_id,
                RelayScope::from_str_lossy(&scope_s),
            )?;
            conn.execute(
                "DELETE FROM relay_nodes WHERE node_id = ?1",
                params![node_id],
            )
            .map_err(map_sqlite_err)?;
            Ok(peers)
        })
        .await
    }

    pub(super) async fn admin_rotate_mesh_group_invite_impl(
        &self,
        group_id: &str,
        now: DateTime<Utc>,
    ) -> Result<(MeshGroupInviteView, Vec<String>), StoreError> {
        let group_id = group_id.trim().to_owned();
        let now_str = now.to_rfc3339();
        let hub_sk = self.hub_signing_key();
        self.run(move |conn| {
            let tx = conn.transaction().map_err(map_sqlite_err)?;
            let exists: Option<i64> = tx
                .query_row(
                    "SELECT 1 FROM mesh_groups WHERE id = ?1 AND dissolved_at IS NULL",
                    params![group_id],
                    |r| r.get(0),
                )
                .optional()
                .map_err(map_sqlite_err)?;
            if exists.is_none() {
                return Err(StoreError::NotFound("mesh group not found".into()));
            }
            tx.execute(
                "UPDATE mesh_group_invites SET revoked_at = ?2
                 WHERE group_id = ?1 AND revoked_at IS NULL",
                params![group_id, now_str],
            )
            .map_err(map_sqlite_err)?;

            let code = generate_mesh_group_code_pub();
            let code_hash = sha256_hex(&code);
            let invite_id = format!("mgi_{}", &Uuid::new_v4().simple().to_string()[..16]);
            let aad = format!("mesh_group_invite:{group_id}");
            let code_hub_sealed = seal_code_for_hub_pub(hub_sk.as_ref(), &aad, &code);
            tx.execute(
                "INSERT INTO mesh_group_invites
                    (id, group_id, code_hash, code_sealed, code_hub_sealed, created_by_node_id,
                     max_uses, used_count, expires_at, revoked_at, created_at)
                 VALUES (?1, ?2, ?3, NULL, ?4, NULL, NULL, 0, NULL, NULL, ?5)",
                params![invite_id, group_id, code_hash, code_hub_sealed, now_str],
            )
            .map_err(map_sqlite_err)?;
            tx.execute(
                "UPDATE mesh_groups SET updated_at = ?2 WHERE id = ?1",
                params![group_id, now_str],
            )
            .map_err(map_sqlite_err)?;

            let members = collect_group_member_node_ids_sync(&tx, &group_id)?;
            tx.commit().map_err(map_sqlite_err)?;
            Ok((
                MeshGroupInviteView {
                    id: invite_id,
                    group_id,
                    code: Some(code),
                    code_sealed: None,
                    max_uses: None,
                    used_count: 0,
                    expires_at: None,
                    created_at: now_str,
                    revoked_at: None,
                },
                members,
            ))
        })
        .await
    }

    pub(super) async fn admin_list_control_sessions_impl(
        &self,
        now: DateTime<Utc>,
    ) -> Result<Vec<AdminControlSessionView>, StoreError> {
        let now_str = now.to_rfc3339();
        self.run(move |conn| {
            let mut stmt = conn
                .prepare(
                    "SELECT s.id, s.host_node_id, COALESCE(hd.name, s.host_node_id),
                            s.controller_node_id,
                            COALESCE(NULLIF(s.controller_name, ''), cd.name, s.controller_node_id),
                            s.invite_kind, s.status, s.created_at, s.expires_at, s.closed_at
                     FROM control_sessions s
                     LEFT JOIN devices hd ON hd.node_id = s.host_node_id
                     LEFT JOIN devices cd ON cd.node_id = s.controller_node_id
                     ORDER BY
                        CASE WHEN s.status = 'active' AND s.expires_at > ?1 THEN 0 ELSE 1 END ASC,
                        s.created_at DESC
                     LIMIT 100",
                )
                .map_err(map_sqlite_err)?;
            let rows = stmt
                .query_map(params![now_str], |r| {
                    let raw_status: String = r.get(6)?;
                    let expires_at: String = r.get(8)?;
                    let status = if raw_status == "active" && expires_at.as_str() <= now_str.as_str()
                    {
                        "expired".to_owned()
                    } else {
                        raw_status
                    };
                    Ok(AdminControlSessionView {
                        id: r.get(0)?,
                        host_node_id: r.get(1)?,
                        host_name: r.get(2)?,
                        controller_node_id: r.get(3)?,
                        controller_name: r.get(4)?,
                        invite_kind: r.get(5)?,
                        status,
                        created_at: r.get(7)?,
                        expires_at,
                        closed_at: r.get(9)?,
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

    pub(super) async fn admin_revoke_control_session_impl(
        &self,
        session_id: &str,
        now: DateTime<Utc>,
    ) -> Result<(String, String), StoreError> {
        let session_id = session_id.trim().to_owned();
        let now_str = now.to_rfc3339();
        self.run(move |conn| {
            let row: Option<(String, String)> = conn
                .query_row(
                    "SELECT host_node_id, controller_node_id FROM control_sessions WHERE id = ?1",
                    params![session_id],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()
                .map_err(map_sqlite_err)?;
            let Some((host_id, ctrl_id)) = row else {
                return Err(StoreError::NotFound("control session not found".into()));
            };
            conn.execute(
                "UPDATE control_sessions SET status = 'revoked', closed_at = COALESCE(closed_at, ?2)
                 WHERE id = ?1",
                params![session_id, now_str],
            )
            .map_err(map_sqlite_err)?;
            Ok((host_id, ctrl_id))
        })
        .await
    }

    pub(super) async fn admin_list_audit_logs_impl(
        &self,
        limit: usize,
    ) -> Result<Vec<AdminAuditLogView>, StoreError> {
        let lim = (limit.clamp(1, 500)) as i64;
        self.run(move |conn| {
            let mut stmt = conn
                .prepare(
                    "SELECT l.id, l.actor_node_id, d.name, l.action, l.target, l.detail_json, l.created_at
                     FROM audit_logs l
                     LEFT JOIN devices d ON d.node_id = l.actor_node_id
                     ORDER BY l.id DESC
                     LIMIT ?1",
                )
                .map_err(map_sqlite_err)?;
            let rows = stmt
                .query_map(params![lim], |r| {
                    Ok(AdminAuditLogView {
                        id: r.get(0)?,
                        actor_node_id: r.get(1)?,
                        actor_name: r.get(2)?,
                        action: r.get(3)?,
                        target: r.get(4)?,
                        detail_json: r.get(5)?,
                        created_at: r.get(6)?,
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
}
