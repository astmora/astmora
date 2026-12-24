use astmora_mesh::proto::{
    validate_domain_slug, validate_domain_target_host, CreateDomainRouteRequest,
    DomainRouteTargetKind, DomainRouteView, UpdateDomainRouteRequest,
};
use chrono::{DateTime, Utc};
use rusqlite::{params, Connection, OptionalExtension};
use uuid::Uuid;

use super::{
    sqlite::{map_sqlite_err, parse_dt, SqliteHubStore},
    StoreError,
};

const MAX_DOMAIN_ROUTES_PER_OWNER: i64 = 32;

/// Protected local management / Web Access loopback ports that `http_port` routes must never
/// target directly (operators exposing Astmora Web UI must use `target_kind = "web_ui"` so
/// `ServerWebAccess` token protection is enforced via `ForwardPurpose::Ingress`).
const PROTECTED_LOOPBACK_HTTP_PORTS: &[u16] = &[3000, 8000, 18765];

pub(super) const DOMAIN_ROUTES_SCHEMA_SQL: &str = r#"
CREATE TABLE IF NOT EXISTS domain_routes (
    id               TEXT PRIMARY KEY,
    slug             TEXT NOT NULL UNIQUE,
    node_id          TEXT NOT NULL REFERENCES devices(node_id) ON DELETE CASCADE,
    owner_account_id TEXT NOT NULL,
    target_kind      TEXT NOT NULL DEFAULT 'web_ui',
    target_host      TEXT NOT NULL DEFAULT '127.0.0.1',
    target_port      INTEGER NOT NULL DEFAULT 0,
    target_tls       INTEGER NOT NULL DEFAULT 0,
    enabled          INTEGER NOT NULL DEFAULT 0,
    created_at       TEXT NOT NULL,
    updated_at       TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_domain_routes_node ON domain_routes(node_id);
CREATE INDEX IF NOT EXISTS idx_domain_routes_owner ON domain_routes(owner_account_id);
"#;

fn target_kind_to_str(kind: DomainRouteTargetKind) -> &'static str {
    match kind {
        DomainRouteTargetKind::WebUi => "web_ui",
        DomainRouteTargetKind::HttpPort => "http_port",
    }
}

fn target_kind_from_str(raw: &str) -> DomainRouteTargetKind {
    match raw.trim().to_ascii_lowercase().as_str() {
        "http_port" => DomainRouteTargetKind::HttpPort,
        _ => DomainRouteTargetKind::WebUi,
    }
}

fn is_loopback_host(host: &str) -> bool {
    let clean = host
        .trim()
        .trim_start_matches('[')
        .trim_end_matches(']')
        .to_ascii_lowercase();
    if clean == "localhost" || clean.ends_with(".localhost") {
        return true;
    }
    clean
        .parse::<std::net::IpAddr>()
        .is_ok_and(|ip| ip.to_canonical().is_loopback())
}

fn validate_target_spec(
    kind: DomainRouteTargetKind,
    raw_host: Option<&str>,
    raw_port: Option<u16>,
    target_tls: bool,
) -> Result<(String, u16, bool), StoreError> {
    match kind {
        DomainRouteTargetKind::WebUi => Ok(("127.0.0.1".to_owned(), 0, false)),
        DomainRouteTargetKind::HttpPort => {
            let host = validate_domain_target_host(raw_host.unwrap_or("127.0.0.1"))
                .map_err(StoreError::InvalidInput)?;
            let port = raw_port.unwrap_or(0);
            if port == 0 {
                return Err(StoreError::InvalidInput(
                    "自定义端口转发模式（http_port）必须指定 1~65535 范围内的 target_port".into(),
                ));
            }
            if is_loopback_host(&host) && PROTECTED_LOOPBACK_HTTP_PORTS.contains(&port) {
                return Err(StoreError::InvalidInput(format!(
                    "禁止通过自定义端口直接暴露受保护的本机管理端口 {port}；暴露 Astmora 工作台请使用 target_kind=web_ui"
                )));
            }
            Ok((host, port, target_tls))
        }
    }
}

fn format_fqdn(slug: &str, base_domain: &str) -> String {
    let clean_base = base_domain.trim().trim_matches('.').to_ascii_lowercase();
    if clean_base.is_empty() {
        slug.to_owned()
    } else {
        format!("{slug}.{clean_base}")
    }
}

fn read_domain_route_view_row(
    row: &rusqlite::Row<'_>,
    base_domain: &str,
    now: DateTime<Utc>,
) -> rusqlite::Result<DomainRouteView> {
    let slug: String = row.get(1)?;
    let target_kind_raw: String = row.get(4)?;
    let target_port_i64: i64 = row.get(6)?;
    let target_tls_i64: i64 = row.get(7)?;
    let enabled_i64: i64 = row.get(8)?;
    let expires_at_opt: Option<String> = row.get(12)?;
    let node_online = expires_at_opt
        .as_deref()
        .and_then(|raw| parse_dt(raw).ok())
        .is_some_and(|exp| exp > now);

    Ok(DomainRouteView {
        id: row.get(0)?,
        fqdn: format_fqdn(&slug, base_domain),
        slug,
        node_id: row.get(2)?,
        owner_account_id: row.get(3)?,
        target_kind: target_kind_from_str(&target_kind_raw),
        target_host: row.get(5)?,
        target_port: u16::try_from(target_port_i64).unwrap_or(0),
        target_tls: target_tls_i64 != 0,
        enabled: enabled_i64 != 0,
        created_at: row.get(9)?,
        updated_at: row.get(10)?,
        node_name: row.get::<_, Option<String>>(11)?.unwrap_or_default(),
        node_online,
    })
}

fn fetch_domain_route_by_id_sync(
    conn: &Connection,
    route_id: &str,
    base_domain: &str,
    now: DateTime<Utc>,
) -> Result<Option<DomainRouteView>, StoreError> {
    conn.query_row(
        "SELECT r.id, r.slug, r.node_id, r.owner_account_id, r.target_kind, r.target_host,
                r.target_port, r.target_tls, r.enabled, r.created_at, r.updated_at,
                d.name, e.expires_at
         FROM domain_routes r
         LEFT JOIN devices d ON d.node_id = r.node_id
         LEFT JOIN device_endpoints e ON e.node_id = r.node_id
         WHERE r.id = ?1",
        params![route_id],
        |row| read_domain_route_view_row(row, base_domain, now),
    )
    .optional()
    .map_err(map_sqlite_err)
}

fn nodes_share_trusted_mesh_sync(
    conn: &Connection,
    requester_node_id: &str,
    target_node_id: &str,
) -> Result<bool, StoreError> {
    if requester_node_id.eq_ignore_ascii_case(target_node_id) {
        return Ok(true);
    }
    let same_account: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM devices a JOIN devices b ON a.account_id = b.account_id
             WHERE a.node_id = ?1 AND b.node_id = ?2
               AND a.revoked_at IS NULL AND b.revoked_at IS NULL",
            params![requester_node_id, target_node_id],
            |r| r.get(0),
        )
        .map_err(map_sqlite_err)?;
    if same_account > 0 {
        return Ok(true);
    }
    let same_group: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM mesh_group_members a
             JOIN mesh_group_members b ON a.group_id = b.group_id
             JOIN mesh_groups g ON g.id = a.group_id
             WHERE a.node_id = ?1 AND b.node_id = ?2 AND g.dissolved_at IS NULL",
            params![requester_node_id, target_node_id],
            |r| r.get(0),
        )
        .map_err(map_sqlite_err)?;
    Ok(same_group > 0)
}

impl SqliteHubStore {
    pub(super) async fn list_domain_routes_for_owner_impl(
        &self,
        owner_account_id: &str,
        base_domain: &str,
        now: DateTime<Utc>,
    ) -> Result<Vec<DomainRouteView>, StoreError> {
        let conn = self.conn.clone();
        let owner_account_id = owner_account_id.to_owned();
        let base_domain = base_domain.to_owned();
        tokio::task::spawn_blocking(move || {
            let conn = conn.lock().unwrap_or_else(|e| e.into_inner());
            let mut stmt = conn
                .prepare(
                    "SELECT r.id, r.slug, r.node_id, r.owner_account_id, r.target_kind, r.target_host,
                            r.target_port, r.target_tls, r.enabled, r.created_at, r.updated_at,
                            d.name, e.expires_at
                     FROM domain_routes r
                     LEFT JOIN devices d ON d.node_id = r.node_id
                     LEFT JOIN device_endpoints e ON e.node_id = r.node_id
                     WHERE r.owner_account_id = ?1
                     ORDER BY r.slug ASC",
                )
                .map_err(map_sqlite_err)?;
            let rows = stmt
                .query_map(params![owner_account_id], |row| {
                    read_domain_route_view_row(row, &base_domain, now)
                })
                .map_err(map_sqlite_err)?
                .collect::<Result<Vec<_>, _>>()
                .map_err(map_sqlite_err)?;
            Ok(rows)
        })
        .await
        .map_err(|e| StoreError::Storage(e.to_string()))?
    }

    pub(super) async fn admin_list_domain_routes_impl(
        &self,
        base_domain: &str,
        now: DateTime<Utc>,
    ) -> Result<Vec<DomainRouteView>, StoreError> {
        let conn = self.conn.clone();
        let base_domain = base_domain.to_owned();
        tokio::task::spawn_blocking(move || {
            let conn = conn.lock().unwrap_or_else(|e| e.into_inner());
            let mut stmt = conn
                .prepare(
                    "SELECT r.id, r.slug, r.node_id, r.owner_account_id, r.target_kind, r.target_host,
                            r.target_port, r.target_tls, r.enabled, r.created_at, r.updated_at,
                            d.name, e.expires_at
                     FROM domain_routes r
                     LEFT JOIN devices d ON d.node_id = r.node_id
                     LEFT JOIN device_endpoints e ON e.node_id = r.node_id
                     ORDER BY r.slug ASC",
                )
                .map_err(map_sqlite_err)?;
            let rows = stmt
                .query_map([], |row| read_domain_route_view_row(row, &base_domain, now))
                .map_err(map_sqlite_err)?
                .collect::<Result<Vec<_>, _>>()
                .map_err(map_sqlite_err)?;
            Ok(rows)
        })
        .await
        .map_err(|e| StoreError::Storage(e.to_string()))?
    }

    pub(super) async fn create_domain_route_impl(
        &self,
        actor_account_id: Option<&str>,
        is_admin: bool,
        req: &CreateDomainRouteRequest,
        base_domain: &str,
        now: DateTime<Utc>,
    ) -> Result<DomainRouteView, StoreError> {
        let slug = validate_domain_slug(&req.slug, is_admin).map_err(StoreError::InvalidInput)?;
        let target_node_id = req.node_id.trim().to_ascii_lowercase();
        if target_node_id.is_empty() {
            return Err(StoreError::InvalidInput("目标设备 node_id 不能为空".into()));
        }
        let (target_host, target_port, target_tls) = validate_target_spec(
            req.target_kind,
            req.target_host.as_deref(),
            req.target_port,
            req.target_tls,
        )?;
        let target_kind = req.target_kind;
        let enabled = req.enabled;
        let actor_account_id = actor_account_id.map(str::to_owned);
        let base_domain = base_domain.to_owned();
        let conn = self.conn.clone();

        tokio::task::spawn_blocking(move || {
            let conn = conn.lock().unwrap_or_else(|e| e.into_inner());
            let device_row: Option<(String, Option<String>)> = conn
                .query_row(
                    "SELECT account_id, revoked_at FROM devices WHERE node_id = ?1",
                    params![target_node_id],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()
                .map_err(map_sqlite_err)?;
            let Some((dev_account_id, revoked_at)) = device_row else {
                return Err(StoreError::NotFound(format!(
                    "目标设备不存在：{target_node_id}"
                )));
            };
            if revoked_at.is_some() {
                return Err(StoreError::Forbidden("目标设备已被吊销，无法绑定公网域名".into()));
            }
            if !is_admin {
                let caller_acct = actor_account_id.as_deref().unwrap_or_default();
                if caller_acct.is_empty() || dev_account_id != caller_acct {
                    return Err(StoreError::Forbidden(
                        "只能为当前账号名下的设备绑定公网域名".into(),
                    ));
                }
                let existing_count: i64 = conn
                    .query_row(
                        "SELECT COUNT(*) FROM domain_routes WHERE owner_account_id = ?1",
                        params![dev_account_id],
                        |r| r.get(0),
                    )
                    .map_err(map_sqlite_err)?;
                if existing_count >= MAX_DOMAIN_ROUTES_PER_OWNER {
                    return Err(StoreError::InvalidInput(format!(
                        "单个账号最多绑定 {MAX_DOMAIN_ROUTES_PER_OWNER} 条公网域名路由"
                    )));
                }
            }

            let id = format!("dr_{}", Uuid::new_v4().simple());
            let now_str = now.to_rfc3339();
            let res = conn.execute(
                "INSERT INTO domain_routes (
                    id, slug, node_id, owner_account_id, target_kind, target_host,
                    target_port, target_tls, enabled, created_at, updated_at
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
                params![
                    id,
                    slug,
                    target_node_id,
                    dev_account_id,
                    target_kind_to_str(target_kind),
                    target_host,
                    i64::from(target_port),
                    if target_tls { 1i64 } else { 0i64 },
                    if enabled { 1i64 } else { 0i64 },
                    now_str,
                    now_str,
                ],
            );
            if let Err(err) = res {
                if let rusqlite::Error::SqliteFailure(ref sf, _) = err {
                    if sf.extended_code == rusqlite::ffi::SQLITE_CONSTRAINT_UNIQUE {
                        return Err(StoreError::Conflict(format!("子域名 '{slug}' 已被占用")));
                    }
                }
                return Err(map_sqlite_err(err));
            }
            fetch_domain_route_by_id_sync(&conn, &id, &base_domain, now)?
                .ok_or_else(|| StoreError::Storage("domain route disappeared after insert".into()))
        })
        .await
        .map_err(|e| StoreError::Storage(e.to_string()))?
    }

    pub(super) async fn update_domain_route_impl(
        &self,
        route_id: &str,
        actor_account_id: Option<&str>,
        is_admin: bool,
        req: &UpdateDomainRouteRequest,
        base_domain: &str,
        now: DateTime<Utc>,
    ) -> Result<DomainRouteView, StoreError> {
        let route_id = route_id.trim().to_owned();
        let actor_account_id = actor_account_id.map(str::to_owned);
        let req = req.clone();
        let base_domain = base_domain.to_owned();
        let conn = self.conn.clone();

        tokio::task::spawn_blocking(move || {
            let conn = conn.lock().unwrap_or_else(|e| e.into_inner());
            let Some(existing) = fetch_domain_route_by_id_sync(&conn, &route_id, &base_domain, now)?
            else {
                return Err(StoreError::NotFound(format!(
                    "公网域名路由不存在：{route_id}"
                )));
            };
            if !is_admin {
                let caller_acct = actor_account_id.as_deref().unwrap_or_default();
                if caller_acct.is_empty() || existing.owner_account_id != caller_acct {
                    return Err(StoreError::Forbidden("无权修改其他账号的公网域名路由".into()));
                }
            }

            let next_slug = match req.slug.as_deref() {
                Some(raw) => validate_domain_slug(raw, is_admin).map_err(StoreError::InvalidInput)?,
                None => existing.slug.clone(),
            };
            let next_node_id = match req.node_id.as_deref() {
                Some(raw) => {
                    let nid = raw.trim().to_ascii_lowercase();
                    let dev: Option<(String, Option<String>)> = conn
                        .query_row(
                            "SELECT account_id, revoked_at FROM devices WHERE node_id = ?1",
                            params![nid],
                            |r| Ok((r.get(0)?, r.get(1)?)),
                        )
                        .optional()
                        .map_err(map_sqlite_err)?;
                    let Some((dev_acct, revoked)) = dev else {
                        return Err(StoreError::NotFound(format!("目标设备不存在：{nid}")));
                    };
                    if revoked.is_some() {
                        return Err(StoreError::Forbidden("目标设备已被吊销".into()));
                    }
                    if !is_admin && dev_acct != existing.owner_account_id {
                        return Err(StoreError::Forbidden(
                            "不能将路由指向其他账号的设备".into(),
                        ));
                    }
                    nid
                }
                None => existing.node_id.clone(),
            };
            let next_kind = req.target_kind.unwrap_or(existing.target_kind);
            let next_host_in = req.target_host.as_deref().or(Some(existing.target_host.as_str()));
            let next_port_in = req.target_port.or(Some(existing.target_port));
            let next_tls_in = req.target_tls.unwrap_or(existing.target_tls);
            let (next_host, next_port, next_tls) =
                validate_target_spec(next_kind, next_host_in, next_port_in, next_tls_in)?;
            let next_enabled = req.enabled.unwrap_or(existing.enabled);

            let res = conn.execute(
                "UPDATE domain_routes
                 SET slug = ?1, node_id = ?2, target_kind = ?3, target_host = ?4,
                     target_port = ?5, target_tls = ?6, enabled = ?7, updated_at = ?8
                 WHERE id = ?9",
                params![
                    next_slug,
                    next_node_id,
                    target_kind_to_str(next_kind),
                    next_host,
                    i64::from(next_port),
                    if next_tls { 1i64 } else { 0i64 },
                    if next_enabled { 1i64 } else { 0i64 },
                    now.to_rfc3339(),
                    route_id,
                ],
            );
            if let Err(err) = res {
                if let rusqlite::Error::SqliteFailure(ref sf, _) = err {
                    if sf.extended_code == rusqlite::ffi::SQLITE_CONSTRAINT_UNIQUE {
                        return Err(StoreError::Conflict(format!("子域名 '{next_slug}' 已被占用")));
                    }
                }
                return Err(map_sqlite_err(err));
            }
            fetch_domain_route_by_id_sync(&conn, &route_id, &base_domain, now)?
                .ok_or_else(|| StoreError::NotFound(route_id))
        })
        .await
        .map_err(|e| StoreError::Storage(e.to_string()))?
    }

    pub(super) async fn delete_domain_route_impl(
        &self,
        route_id: &str,
        actor_account_id: Option<&str>,
        is_admin: bool,
    ) -> Result<(), StoreError> {
        let route_id = route_id.trim().to_owned();
        let actor_account_id = actor_account_id.map(str::to_owned);
        let conn = self.conn.clone();
        tokio::task::spawn_blocking(move || {
            let conn = conn.lock().unwrap_or_else(|e| e.into_inner());
            let owner_opt: Option<String> = conn
                .query_row(
                    "SELECT owner_account_id FROM domain_routes WHERE id = ?1",
                    params![route_id],
                    |r| r.get(0),
                )
                .optional()
                .map_err(map_sqlite_err)?;
            let Some(owner) = owner_opt else {
                return Err(StoreError::NotFound(format!(
                    "公网域名路由不存在：{route_id}"
                )));
            };
            if !is_admin {
                let caller_acct = actor_account_id.as_deref().unwrap_or_default();
                if caller_acct.is_empty() || owner != caller_acct {
                    return Err(StoreError::Forbidden("无权删除其他账号的公网域名路由".into()));
                }
            }
            conn.execute("DELETE FROM domain_routes WHERE id = ?1", params![route_id])
                .map_err(map_sqlite_err)?;
            Ok(())
        })
        .await
        .map_err(|e| StoreError::Storage(e.to_string()))?
    }

    pub(super) async fn resolve_domain_route_by_slug_impl(
        &self,
        slug: &str,
        requester_node_id: Option<&str>,
        bypass_peer_check: bool,
        base_domain: &str,
        now: DateTime<Utc>,
    ) -> Result<Option<DomainRouteView>, StoreError> {
        let slug = slug.trim().to_ascii_lowercase();
        if slug.is_empty() {
            return Ok(None);
        }
        let requester_node_id = requester_node_id.map(|s| s.trim().to_ascii_lowercase());
        let base_domain = base_domain.to_owned();
        let conn = self.conn.clone();

        tokio::task::spawn_blocking(move || {
            let conn = conn.lock().unwrap_or_else(|e| e.into_inner());
            let found = conn
                .query_row(
                    "SELECT r.id, r.slug, r.node_id, r.owner_account_id, r.target_kind, r.target_host,
                            r.target_port, r.target_tls, r.enabled, r.created_at, r.updated_at,
                            d.name, e.expires_at
                     FROM domain_routes r
                     JOIN devices d ON d.node_id = r.node_id
                     LEFT JOIN device_endpoints e ON e.node_id = r.node_id
                     WHERE r.slug = ?1 AND r.enabled = 1 AND d.revoked_at IS NULL",
                    params![slug],
                    |row| read_domain_route_view_row(row, &base_domain, now),
                )
                .optional()
                .map_err(map_sqlite_err)?;

            let Some(route) = found else {
                return Ok(None);
            };
            if bypass_peer_check {
                return Ok(Some(route));
            }
            let Some(req_nid) = requester_node_id.as_deref() else {
                return Ok(None);
            };
            if nodes_share_trusted_mesh_sync(&conn, req_nid, &route.node_id)? {
                Ok(Some(route))
            } else {
                Ok(None)
            }
        })
        .await
        .map_err(|e| StoreError::Storage(e.to_string()))?
    }
}
