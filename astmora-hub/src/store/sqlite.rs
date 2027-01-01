use std::{
    net::SocketAddr,
    path::Path,
    sync::{Arc, Mutex, RwLock},
};

use astmora_mesh::proto::{
    AdminCreateMeshGroupRequest, ControlInviteKind, ControlInvitesResponse, ControlSessionView,
    CreateGroupRequest, CreateGroupTaskRequest, CreateMeshGroupInviteRequest,
    CreateMeshGroupRequest, DeviceCapabilitiesDto, GroupCatchupResponse, GroupEventView,
    GroupMemberView, GroupSummaryView, GroupTaskView, GroupView, JoinRequestView,
    MeshGroupInviteView, MeshGroupMemberView, MeshGroupRole, MeshGroupView, PairInviteMode,
    PostGroupEventRequest, PostGroupSummaryRequest, PublishRelayRequest, RelayEndpointView,
    ReviewGroupTaskRequest, ReviewJoinRequestBody, SubmitGroupTaskResultRequest,
    UpdateGroupMemberBody, UpdateGroupRequest, UpdateMeshGroupRequest, SCOPE_GROUP,
    SCOPE_WORKBENCH, SCOPE_XFER,
};
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use iroh_base::SecretKey;
use rusqlite::{params, Connection, OptionalExtension};
use uuid::Uuid;

use super::{
    AccountRecord, AdminAccountView, AdminAuditLogView, AdminControlSessionView, AdminDeviceView,
    AdminOverviewStats, AdminRelayView, CreateAccountProfileInput, DeviceEndpointRecord,
    DeviceRecord, EnrollDeviceInput, HubStore, NodeWithStatus, OAuthUpsertAccountInput,
    PeerGrantRecord, RedeemControlInviteStoreResult, RefreshControlInviteStoreResult, StoreError,
    SubmitHubStorePackageInput, UpsertDeviceInput,
};

const HUB_SCHEMA_USER_VERSION: i64 = 1;

const SCHEMA_SQL: &str = r#"
PRAGMA journal_mode = WAL;
PRAGMA synchronous = NORMAL;
PRAGMA foreign_keys = ON;
PRAGMA busy_timeout = 5000;

CREATE TABLE IF NOT EXISTS accounts (
    id                TEXT PRIMARY KEY,
    handle            TEXT NOT NULL UNIQUE,
    password_hash     TEXT NOT NULL,
    auth_kind         TEXT NOT NULL DEFAULT 'password',
    email             TEXT,
    email_verified_at TEXT,
    display_name      TEXT,
    avatar_url        TEXT,
    created_at        TEXT NOT NULL,
    disabled_at       TEXT
);

CREATE TABLE IF NOT EXISTS email_verification_codes (
    id          TEXT PRIMARY KEY,
    email       TEXT NOT NULL,
    purpose     TEXT NOT NULL,
    code_hash   TEXT NOT NULL,
    attempts    INTEGER NOT NULL DEFAULT 0,
    expires_at  TEXT NOT NULL,
    consumed_at TEXT,
    created_at  TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_email_codes_email_created
    ON email_verification_codes(email, created_at DESC);

CREATE TABLE IF NOT EXISTS account_identities (
    id               TEXT PRIMARY KEY,
    account_id       TEXT NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    provider         TEXT NOT NULL,
    provider_user_id TEXT NOT NULL,
    email            TEXT,
    display_name     TEXT,
    avatar_url       TEXT,
    created_at       TEXT NOT NULL,
    updated_at       TEXT NOT NULL,
    UNIQUE(provider, provider_user_id)
);
CREATE INDEX IF NOT EXISTS idx_account_identities_account
    ON account_identities(account_id);

CREATE TABLE IF NOT EXISTS account_sessions (
    token_hash    TEXT PRIMARY KEY,
    account_id    TEXT NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    expires_at    TEXT NOT NULL,
    created_at    TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_account_sessions_account ON account_sessions(account_id);

CREATE TABLE IF NOT EXISTS devices (
    node_id           TEXT PRIMARY KEY,
    account_id        TEXT NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    name              TEXT NOT NULL,
    mesh_ip           TEXT,
    legacy_device_id  TEXT,
    machine_id        TEXT,
    os                TEXT NOT NULL DEFAULT '',
    arch              TEXT NOT NULL DEFAULT '',
    app_version       TEXT NOT NULL DEFAULT '',
    capabilities_json TEXT NOT NULL DEFAULT '{}',
    revoked_at        TEXT,
    created_at        TEXT NOT NULL,
    last_seen_at      TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_devices_account ON devices(account_id);

CREATE TABLE IF NOT EXISTS device_endpoints (
    node_id           TEXT PRIMARY KEY REFERENCES devices(node_id) ON DELETE CASCADE,
    relay_url         TEXT NOT NULL,
    direct_addrs_json TEXT NOT NULL DEFAULT '[]',
    updated_at        TEXT NOT NULL,
    expires_at        TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS pair_invites (
    code_hash           TEXT PRIMARY KEY,
    issuer_node_id      TEXT NOT NULL REFERENCES devices(node_id) ON DELETE CASCADE,
    issuer_account_id   TEXT NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    scopes_json         TEXT NOT NULL,
    mode                TEXT NOT NULL DEFAULT 'peer_grant',
    expires_at          TEXT NOT NULL,
    redeemed_by_node_id TEXT,
    redeemed_at         TEXT
);
CREATE INDEX IF NOT EXISTS idx_pair_invites_issuer ON pair_invites(issuer_node_id);

CREATE TABLE IF NOT EXISTS peer_grants (
    id            TEXT PRIMARY KEY,
    owner_node_id TEXT NOT NULL REFERENCES devices(node_id) ON DELETE CASCADE,
    peer_node_id  TEXT NOT NULL REFERENCES devices(node_id) ON DELETE CASCADE,
    scopes_json   TEXT NOT NULL,
    created_at    TEXT NOT NULL,
    revoked_at    TEXT,
    UNIQUE(owner_node_id, peer_node_id)
);
CREATE INDEX IF NOT EXISTS idx_peer_grants_peer ON peer_grants(peer_node_id);

CREATE TABLE IF NOT EXISTS audit_logs (
    id            INTEGER PRIMARY KEY AUTOINCREMENT,
    actor_node_id TEXT,
    action        TEXT NOT NULL,
    target        TEXT NOT NULL,
    detail_json   TEXT NOT NULL DEFAULT '{}',
    created_at    TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_audit_logs_created ON audit_logs(created_at);
"#;

#[derive(Clone)]
pub struct SqliteHubStore {
    pub(super) conn: Arc<Mutex<Connection>>,
    hub_signing_key: Arc<RwLock<Option<SecretKey>>>,
}

fn run_in_immediate_tx<F>(conn: &Connection, disable_fk: bool, f: F) -> Result<(), StoreError>
where
    F: FnOnce(&Connection) -> Result<(), StoreError>,
{
    if disable_fk {
        conn.execute_batch("PRAGMA foreign_keys = OFF;")
            .map_err(map_sqlite_err)?;
    }
    if let Err(err) = conn.execute_batch("BEGIN IMMEDIATE;").map_err(map_sqlite_err) {
        if disable_fk {
            let _ = conn.execute_batch("PRAGMA foreign_keys = ON;");
        }
        return Err(err);
    }
    let result = match f(conn) {
        Ok(()) => conn.execute_batch("COMMIT;").map_err(map_sqlite_err),
        Err(err) => {
            let _ = conn.execute_batch("ROLLBACK;");
            Err(err)
        }
    };
    if disable_fk {
        let _ = conn.execute_batch("PRAGMA foreign_keys = ON;");
    }
    result
}

fn run_migrations(conn: &Connection) -> Result<(), StoreError> {
    let mut stmt = conn
        .prepare("PRAGMA table_info(pair_invites)")
        .map_err(map_sqlite_err)?;
    let cols: Vec<String> = stmt
        .query_map([], |r| r.get::<_, String>(1))
        .map_err(map_sqlite_err)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(map_sqlite_err)?;
    if !cols.iter().any(|c| c == "mode") {
        conn.execute(
            "ALTER TABLE pair_invites ADD COLUMN mode TEXT NOT NULL DEFAULT 'peer_grant'",
            [],
        )
        .map_err(map_sqlite_err)?;
    }

    let mut dstmt = conn
        .prepare("PRAGMA table_info(devices)")
        .map_err(map_sqlite_err)?;
    let dcols: Vec<String> = dstmt
        .query_map([], |r| r.get::<_, String>(1))
        .map_err(map_sqlite_err)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(map_sqlite_err)?;
    if !dcols.iter().any(|c| c == "machine_id") {
        conn.execute("ALTER TABLE devices ADD COLUMN machine_id TEXT", [])
            .map_err(map_sqlite_err)?;
    }
    if !dcols.iter().any(|c| c == "mesh_ip") {
        conn.execute("ALTER TABLE devices ADD COLUMN mesh_ip TEXT", [])
            .map_err(map_sqlite_err)?;
    }
    if !dcols.iter().any(|c| c == "mesh_domain") {
        conn.execute("ALTER TABLE devices ADD COLUMN mesh_domain TEXT", [])
            .map_err(map_sqlite_err)?;
    }
    if !dcols.iter().any(|c| c == "name_customized") {
        conn.execute(
            "ALTER TABLE devices ADD COLUMN name_customized INTEGER NOT NULL DEFAULT 0",
            [],
        )
        .map_err(map_sqlite_err)?;
    }
    conn.execute(
        "CREATE INDEX IF NOT EXISTS idx_devices_machine_id ON devices(machine_id)",
        [],
    )
    .map_err(map_sqlite_err)?;
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS hub_market_apps (
            id TEXT PRIMARY KEY,
            owner_account_id TEXT NOT NULL,
            host_node_id TEXT NOT NULL,
            plugin_id TEXT NOT NULL,
            subdomain TEXT NOT NULL,
            port INTEGER NOT NULL DEFAULT 80,
            name TEXT NOT NULL,
            description TEXT NOT NULL DEFAULT '',
            category TEXT NOT NULL DEFAULT 'general',
            icon TEXT NOT NULL DEFAULT 'globe',
            tags_json TEXT NOT NULL DEFAULT '[]',
            access_mode TEXT NOT NULL DEFAULT 'open',
            default_role TEXT NOT NULL DEFAULT 'member',
            review_account TEXT,
            review_instructions TEXT,
            review_status TEXT NOT NULL DEFAULT 'pending',
            review_note TEXT,
            reviewed_at TEXT,
            created_at TEXT NOT NULL,
            updated_at TEXT NOT NULL,
            UNIQUE(host_node_id, plugin_id)
        );
        CREATE INDEX IF NOT EXISTS idx_hub_market_apps_status ON hub_market_apps(review_status, updated_at DESC);
        CREATE INDEX IF NOT EXISTS idx_hub_market_apps_owner ON hub_market_apps(owner_account_id);
        CREATE TABLE IF NOT EXISTS hub_store_packages (
            id TEXT PRIMARY KEY,
            app_id TEXT NOT NULL,
            version TEXT NOT NULL,
            owner_account_id TEXT NOT NULL,
            host_node_id TEXT,
            name TEXT NOT NULL,
            description TEXT NOT NULL DEFAULT '',
            category TEXT NOT NULL DEFAULT 'general',
            icon TEXT NOT NULL DEFAULT 'box',
            tags_json TEXT NOT NULL DEFAULT '[]',
            runtime_kind TEXT NOT NULL DEFAULT 'frontend_only',
            has_native_ui INTEGER NOT NULL DEFAULT 0,
            permissions_json TEXT NOT NULL DEFAULT '{}',
            min_core_version TEXT,
            package_sha256 TEXT NOT NULL,
            package_size_bytes INTEGER NOT NULL,
            file_rel_path TEXT NOT NULL,
            changelog TEXT NOT NULL DEFAULT '',
            review_status TEXT NOT NULL DEFAULT 'pending',
            review_note TEXT,
            reviewed_at TEXT,
            created_at TEXT NOT NULL,
            updated_at TEXT NOT NULL,
            UNIQUE(app_id, version)
        );
        CREATE INDEX IF NOT EXISTS idx_hub_store_packages_status ON hub_store_packages(review_status, updated_at DESC);
        CREATE INDEX IF NOT EXISTS idx_hub_store_packages_app ON hub_store_packages(app_id, created_at DESC);
        CREATE INDEX IF NOT EXISTS idx_hub_store_packages_owner ON hub_store_packages(owner_account_id);",
    )
    .map_err(map_sqlite_err)?;
    {
        let mut mstmt = conn
            .prepare("PRAGMA table_info(hub_market_apps)")
            .map_err(map_sqlite_err)?;
        let mcols: Vec<String> = mstmt
            .query_map([], |r| r.get::<_, String>(1))
            .map_err(map_sqlite_err)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(map_sqlite_err)?;
        if !mcols.iter().any(|c| c == "review_account") {
            conn.execute("ALTER TABLE hub_market_apps ADD COLUMN review_account TEXT", [])
                .map_err(map_sqlite_err)?;
        }
        if !mcols.iter().any(|c| c == "review_instructions") {
            conn.execute(
                "ALTER TABLE hub_market_apps ADD COLUMN review_instructions TEXT",
                [],
            )
            .map_err(map_sqlite_err)?;
        }
    }
    conn.execute(
        "UPDATE devices SET mesh_ip = NULL WHERE revoked_at IS NOT NULL AND mesh_ip IS NOT NULL",
        [],
    )
    .map_err(map_sqlite_err)?;
    conn.execute(
        "CREATE UNIQUE INDEX IF NOT EXISTS idx_devices_mesh_ip
         ON devices(mesh_ip) WHERE mesh_ip IS NOT NULL",
        [],
    )
    .map_err(map_sqlite_err)?;
    conn.execute(
        "CREATE UNIQUE INDEX IF NOT EXISTS idx_devices_mesh_domain
         ON devices(mesh_domain) WHERE mesh_domain IS NOT NULL",
        [],
    )
    .map_err(map_sqlite_err)?;
    // Migrate legacy `100.88.x.y` or missing Mesh IPs cleanly into `10.123.45.1..=254`
    // atomically inside a single transaction while preserving relative ordering.
    run_in_immediate_tx(conn, false, |tx_conn| {
        let migrate_nodes: Vec<String> = {
            let mut m_stmt = tx_conn
                .prepare(
                    "SELECT node_id, mesh_ip, created_at FROM devices
                     WHERE revoked_at IS NULL",
                )
                .map_err(map_sqlite_err)?;
            let mut raw_rows: Vec<(String, Option<String>, String)> = m_stmt
                .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
                .map_err(map_sqlite_err)?
                .collect::<Result<Vec<_>, _>>()
                .map_err(map_sqlite_err)?;
            raw_rows.retain(|(_, ip, _)| {
                ip.as_deref()
                    .and_then(parse_mesh_ipv4_pair)
                    .is_none()
            });
            raw_rows.sort_by(|a, b| {
                let legacy_key = |opt: &Option<String>| -> (u8, u8) {
                    opt.as_deref()
                        .and_then(|s| s.trim().parse::<std::net::Ipv4Addr>().ok())
                        .map(|ip| {
                            let [_, _, c, d] = ip.octets();
                            (c, d)
                        })
                        .unwrap_or((u8::MAX, u8::MAX))
                };
                legacy_key(&a.1)
                    .cmp(&legacy_key(&b.1))
                    .then_with(|| a.2.cmp(&b.2))
                    .then_with(|| a.0.cmp(&b.0))
            });
            raw_rows.into_iter().map(|(nid, _, _)| nid).collect()
        };
        for node_id in &migrate_nodes {
            tx_conn
                .execute(
                    "UPDATE devices SET mesh_ip = NULL WHERE node_id = ?1",
                    params![node_id],
                )
                .map_err(map_sqlite_err)?;
        }
        for node_id in migrate_nodes {
            let ip = allocate_next_mesh_ip_sync(tx_conn)?;
            tx_conn
                .execute(
                    "UPDATE devices SET mesh_ip = ?2 WHERE node_id = ?1",
                    params![node_id, ip],
                )
                .map_err(map_sqlite_err)?;
        }
        Ok(())
    })?;

    let mut gstmt = conn
        .prepare("PRAGMA table_info(groups)")
        .map_err(map_sqlite_err)?;
    let gcols: Vec<String> = gstmt
        .query_map([], |r| r.get::<_, String>(1))
        .map_err(map_sqlite_err)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(map_sqlite_err)?;
    if !gcols.iter().any(|c| c == "is_default") {
        conn.execute(
            "ALTER TABLE groups ADD COLUMN is_default INTEGER NOT NULL DEFAULT 0",
            [],
        )
        .map_err(map_sqlite_err)?;
    }
    if !gcols.iter().any(|c| c == "is_account_mesh_all") {
        conn.execute(
            "ALTER TABLE groups ADD COLUMN is_account_mesh_all INTEGER NOT NULL DEFAULT 0",
            [],
        )
        .map_err(map_sqlite_err)?;
    }
    conn.execute(
        "CREATE TABLE IF NOT EXISTS group_default_opt_outs (
            group_id     TEXT NOT NULL REFERENCES groups(id) ON DELETE CASCADE,
            node_id      TEXT NOT NULL REFERENCES devices(node_id) ON DELETE CASCADE,
            opted_out_at TEXT NOT NULL,
            PRIMARY KEY (group_id, node_id)
        )",
        [],
    )
    .map_err(map_sqlite_err)?;

    let mut gastmt = conn
        .prepare("PRAGMA table_info(group_agents)")
        .map_err(map_sqlite_err)?;
    let gacols: Vec<String> = gastmt
        .query_map([], |r| r.get::<_, String>(1))
        .map_err(map_sqlite_err)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(map_sqlite_err)?;
    if !gacols.is_empty() && !gacols.iter().any(|c| c == "nickname") {
        conn.execute(
            "ALTER TABLE group_agents ADD COLUMN nickname TEXT NOT NULL DEFAULT ''",
            [],
        )
        .map_err(map_sqlite_err)?;
    }

    let mut mstmt = conn
        .prepare("PRAGMA table_info(group_event_mentions)")
        .map_err(map_sqlite_err)?;
    let mpks: Vec<i64> = mstmt
        .query_map([], |r| r.get::<_, i64>(5))
        .map_err(map_sqlite_err)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(map_sqlite_err)?;
    let pk_count = mpks.iter().filter(|&&pk| pk > 0).count();
    if !mpks.is_empty() && pk_count < 4 {
        run_in_immediate_tx(conn, false, |tx_conn| {
            tx_conn
                .execute_batch(
                    "CREATE TABLE group_event_mentions_new (
                         group_id          TEXT NOT NULL,
                         seq               INTEGER NOT NULL,
                         mentioned_node_id TEXT NOT NULL,
                         mentioned_agent   TEXT NOT NULL DEFAULT '',
                         PRIMARY KEY (group_id, seq, mentioned_node_id, mentioned_agent),
                         FOREIGN KEY (group_id, seq) REFERENCES group_events(group_id, seq) ON DELETE CASCADE
                     );
                     INSERT OR IGNORE INTO group_event_mentions_new (group_id, seq, mentioned_node_id, mentioned_agent)
                     SELECT group_id, seq, mentioned_node_id, COALESCE(mentioned_agent, '') FROM group_event_mentions;
                     DROP TABLE group_event_mentions;
                     ALTER TABLE group_event_mentions_new RENAME TO group_event_mentions;
                     CREATE INDEX IF NOT EXISTS idx_group_event_mentions_node
                         ON group_event_mentions(mentioned_node_id, group_id, seq);",
                )
                .map_err(map_sqlite_err)
        })?;
    }

    // Allow Hub-managed / bootstrap mesh groups without a device/account owner.
    let mg_owner_notnull: Option<i64> = conn
        .query_row(
            "SELECT \"notnull\" FROM pragma_table_info('mesh_groups') WHERE name = 'owner_node_id'",
            [],
            |r| r.get(0),
        )
        .optional()
        .map_err(map_sqlite_err)?;
    if mg_owner_notnull == Some(1) {
        run_in_immediate_tx(conn, true, |tx_conn| {
            tx_conn
                .execute_batch(
                    "CREATE TABLE mesh_groups_new (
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
                     INSERT INTO mesh_groups_new
                         (id, name, description, is_account_default, owner_node_id, owner_account_id,
                          created_at, updated_at, dissolved_at)
                     SELECT id, name, description, is_account_default, owner_node_id, owner_account_id,
                            created_at, updated_at, dissolved_at
                     FROM mesh_groups;
                     DROP TABLE mesh_groups;
                     ALTER TABLE mesh_groups_new RENAME TO mesh_groups;
                     CREATE INDEX IF NOT EXISTS idx_mesh_groups_owner_account
                         ON mesh_groups(owner_account_id, is_account_default);",
                )
                .map_err(map_sqlite_err)
        })?;
    }

    let mgi_creator_notnull: Option<i64> = conn
        .query_row(
            "SELECT \"notnull\" FROM pragma_table_info('mesh_group_invites') WHERE name = 'created_by_node_id'",
            [],
            |r| r.get(0),
        )
        .optional()
        .map_err(map_sqlite_err)?;
    if mgi_creator_notnull == Some(1) {
        run_in_immediate_tx(conn, true, |tx_conn| {
            tx_conn
                .execute_batch(
                    "CREATE TABLE mesh_group_invites_new (
                         id                 TEXT PRIMARY KEY,
                         group_id           TEXT NOT NULL REFERENCES mesh_groups(id) ON DELETE CASCADE,
                         code_hash          TEXT NOT NULL UNIQUE,
                         code_sealed        TEXT,
                         created_by_node_id TEXT REFERENCES devices(node_id) ON DELETE CASCADE,
                         max_uses           INTEGER,
                         used_count         INTEGER NOT NULL DEFAULT 0,
                         expires_at         TEXT,
                         revoked_at         TEXT,
                         created_at         TEXT NOT NULL
                     );
                     INSERT INTO mesh_group_invites_new
                         (id, group_id, code_hash, code_sealed, created_by_node_id, max_uses, used_count,
                          expires_at, revoked_at, created_at)
                     SELECT id, group_id, code_hash, code_sealed, created_by_node_id, max_uses, used_count,
                            expires_at, revoked_at, created_at
                     FROM mesh_group_invites;
                     DROP TABLE mesh_group_invites;
                     ALTER TABLE mesh_group_invites_new RENAME TO mesh_group_invites;
                     CREATE INDEX IF NOT EXISTS idx_mesh_group_invites_group
                         ON mesh_group_invites(group_id, created_at DESC);",
                )
                .map_err(map_sqlite_err)
        })?;
    }

    let mut mgistmt = conn
        .prepare("PRAGMA table_info(mesh_group_invites)")
        .map_err(map_sqlite_err)?;
    let mgicols: Vec<String> = mgistmt
        .query_map([], |r| r.get::<_, String>(1))
        .map_err(map_sqlite_err)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(map_sqlite_err)?;
    if !mgicols.is_empty() && !mgicols.iter().any(|c| c == "code_hub_sealed") {
        conn.execute(
            "ALTER TABLE mesh_group_invites ADD COLUMN code_hub_sealed TEXT",
            [],
        )
        .map_err(map_sqlite_err)?;
    }

    // Migrate accounts table to support verified email, display_name, avatar_url, and OAuth identities.
    let mut astmt = conn
        .prepare("PRAGMA table_info(accounts)")
        .map_err(map_sqlite_err)?;
    let acols: Vec<String> = astmt
        .query_map([], |r| r.get::<_, String>(1))
        .map_err(map_sqlite_err)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(map_sqlite_err)?;
    drop(astmt);
    if !acols.iter().any(|c| c == "email") {
        conn.execute("ALTER TABLE accounts ADD COLUMN email TEXT", [])
            .map_err(map_sqlite_err)?;
    }
    if !acols.iter().any(|c| c == "email_verified_at") {
        conn.execute("ALTER TABLE accounts ADD COLUMN email_verified_at TEXT", [])
            .map_err(map_sqlite_err)?;
    }
    if !acols.iter().any(|c| c == "display_name") {
        conn.execute("ALTER TABLE accounts ADD COLUMN display_name TEXT", [])
            .map_err(map_sqlite_err)?;
    }
    if !acols.iter().any(|c| c == "avatar_url") {
        conn.execute("ALTER TABLE accounts ADD COLUMN avatar_url TEXT", [])
            .map_err(map_sqlite_err)?;
    }
    conn.execute(
        "CREATE UNIQUE INDEX IF NOT EXISTS idx_accounts_email
         ON accounts(email) WHERE email IS NOT NULL",
        [],
    )
    .map_err(map_sqlite_err)?;
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS email_verification_codes (
             id          TEXT PRIMARY KEY,
             email       TEXT NOT NULL,
             purpose     TEXT NOT NULL,
             code_hash   TEXT NOT NULL,
             attempts    INTEGER NOT NULL DEFAULT 0,
             expires_at  TEXT NOT NULL,
             consumed_at TEXT,
             created_at  TEXT NOT NULL
         );
         CREATE INDEX IF NOT EXISTS idx_email_codes_email_created
             ON email_verification_codes(email, created_at DESC);
         CREATE TABLE IF NOT EXISTS account_identities (
             id               TEXT PRIMARY KEY,
             account_id       TEXT NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
             provider         TEXT NOT NULL,
             provider_user_id TEXT NOT NULL,
             email            TEXT,
             display_name     TEXT,
             avatar_url       TEXT,
             created_at       TEXT NOT NULL,
             updated_at       TEXT NOT NULL,
             UNIQUE(provider, provider_user_id)
         );
         CREATE INDEX IF NOT EXISTS idx_account_identities_account
             ON account_identities(account_id);",
    )
    .map_err(map_sqlite_err)?;
    let current_ver: i64 = conn
        .query_row("PRAGMA user_version", [], |r| r.get(0))
        .unwrap_or(0);
    if current_ver < HUB_SCHEMA_USER_VERSION {
        conn.pragma_update(None, "user_version", HUB_SCHEMA_USER_VERSION)
            .map_err(map_sqlite_err)?;
    }
    Ok(())
}

impl SqliteHubStore {
    pub fn open(path: &Path) -> Result<Self, StoreError> {
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)
                    .map_err(|e| StoreError::Storage(format!("create db dir failed: {e}")))?;
            }
        }
        let conn = Connection::open(path).map_err(|e| StoreError::Storage(e.to_string()))?;
        conn.execute_batch(SCHEMA_SQL)
            .map_err(|e| StoreError::Storage(e.to_string()))?;
        conn.execute_batch(super::sqlite_groups::GROUPS_SCHEMA_SQL)
            .map_err(|e| StoreError::Storage(e.to_string()))?;
        conn.execute_batch(super::sqlite_mesh_groups::MESH_GROUPS_SCHEMA_SQL)
            .map_err(|e| StoreError::Storage(e.to_string()))?;
        conn.execute_batch(super::sqlite_domain_routes::DOMAIN_ROUTES_SCHEMA_SQL)
            .map_err(|e| StoreError::Storage(e.to_string()))?;
        conn.execute_batch(super::sqlite_billing::BILLING_SCHEMA_SQL)
            .map_err(|e| StoreError::Storage(e.to_string()))?;
        run_migrations(&conn)?;
        super::sqlite_billing::seed_default_billing_plans(&conn)?;
        Ok(Self {
            conn: Arc::new(Mutex::new(conn)),
            hub_signing_key: Arc::new(RwLock::new(None)),
        })
    }

    pub fn open_in_memory() -> Result<Self, StoreError> {
        let conn = Connection::open_in_memory().map_err(|e| StoreError::Storage(e.to_string()))?;
        conn.execute_batch(SCHEMA_SQL)
            .map_err(|e| StoreError::Storage(e.to_string()))?;
        conn.execute_batch(super::sqlite_groups::GROUPS_SCHEMA_SQL)
            .map_err(|e| StoreError::Storage(e.to_string()))?;
        conn.execute_batch(super::sqlite_mesh_groups::MESH_GROUPS_SCHEMA_SQL)
            .map_err(|e| StoreError::Storage(e.to_string()))?;
        conn.execute_batch(super::sqlite_domain_routes::DOMAIN_ROUTES_SCHEMA_SQL)
            .map_err(|e| StoreError::Storage(e.to_string()))?;
        conn.execute_batch(super::sqlite_billing::BILLING_SCHEMA_SQL)
            .map_err(|e| StoreError::Storage(e.to_string()))?;
        run_migrations(&conn)?;
        super::sqlite_billing::seed_default_billing_plans(&conn)?;
        Ok(Self {
            conn: Arc::new(Mutex::new(conn)),
            hub_signing_key: Arc::new(RwLock::new(None)),
        })
    }

    pub fn set_hub_signing_key(&self, key: SecretKey) {
        let mut guard = self
            .hub_signing_key
            .write()
            .unwrap_or_else(|e| e.into_inner());
        *guard = Some(key);
    }

    /// Share the underlying SQLite WAL connection (`astmora-hub.db`) with the embedded gateway
    /// so Hub and Gateway live in one single database with zero duplicate files.
    pub fn shared_conn(&self) -> Arc<Mutex<Connection>> {
        Arc::clone(&self.conn)
    }

    pub(super) fn hub_signing_key(&self) -> Option<SecretKey> {
        self.hub_signing_key
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub(super) async fn run<F, T>(&self, f: F) -> Result<T, StoreError>
    where
        F: FnOnce(&mut Connection) -> Result<T, StoreError> + Send + 'static,
        T: Send + 'static,
    {
        let conn = self.conn.clone();
        tokio::task::spawn_blocking(move || {
            let mut guard = conn.lock().unwrap_or_else(|e| e.into_inner());
            f(&mut guard)
        })
        .await
        .map_err(|e| StoreError::Storage(format!("sqlite task failed: {e}")))?
    }
}

pub(super) fn parse_dt(raw: &str) -> Result<DateTime<Utc>, StoreError> {
    DateTime::parse_from_rfc3339(raw)
        .map(|dt| dt.with_timezone(&Utc))
        .map_err(|e| StoreError::Storage(format!("invalid timestamp '{raw}': {e}")))
}

pub(super) fn parse_opt_dt(raw: Option<String>) -> Result<Option<DateTime<Utc>>, StoreError> {
    match raw {
        Some(s) if !s.trim().is_empty() => Ok(Some(parse_dt(&s)?)),
        _ => Ok(None),
    }
}

pub(super) fn map_sqlite_err(err: rusqlite::Error) -> StoreError {
    StoreError::Storage(err.to_string())
}

pub(super) fn parse_mesh_ipv4_pair(raw: &str) -> Option<(u8, u8)> {
    let ip: std::net::Ipv4Addr = raw.trim().parse().ok()?;
    let [a, b, c, d] = ip.octets();
    if a == 10 && b == 123 && c <= 254 && (1..=254).contains(&d) {
        Some((c, d))
    } else {
        None
    }
}

/// Canonical allocation order over `10.123.0.0/16` (64,770 hosts):
/// allocates the legacy primary `/24` (`10.123.45.1..=254`) FIRST so small/existing networks stay
/// 100% compatible with `10.123.45.0/24`, then overflows seamlessly into `10.123.46..=254.1..=254`
/// and `10.123.0..=44.1..=254`.
fn mesh_ipv4_pool_iter() -> impl Iterator<Item = (u8, u8)> {
    let third_octets = std::iter::once(45u8)
        .chain(46u8..=254u8)
        .chain(0u8..=44u8);
    third_octets.flat_map(|c| (1u8..=254u8).map(move |d| (c, d)))
}

/// Normalizes user-supplied Mesh IP input inside `10.123.0.0/16` (default subnet `10.123.45.x`):
/// - `"4"` -> `"10.123.45.4"`
/// - `"45.4"` -> `"10.123.45.4"`
/// - `"46.4"` -> `"10.123.46.4"`
/// - `"10.123.45.4"` -> `"10.123.45.4"`
pub(super) fn normalize_mesh_ipv4(raw: &str) -> Result<String, StoreError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(StoreError::InvalidInput("虚拟组网 IP 不能为空".into()));
    }
    if let Ok(lo) = trimmed.parse::<u8>() {
        if (1..=254).contains(&lo) {
            return Ok(format!("10.123.45.{lo}"));
        }
        return Err(StoreError::InvalidInput("尾号须在 1~254 之间".into()));
    }
    if let Some((hi_s, lo_s)) = trimmed.split_once('.') {
        if !lo_s.contains('.') {
            if let (Ok(hi), Ok(lo)) = (hi_s.parse::<u8>(), lo_s.parse::<u8>()) {
                if hi <= 254 && (1..=254).contains(&lo) {
                    return Ok(format!("10.123.{hi}.{lo}"));
                }
            }
        }
    }
    if let Some((hi, lo)) = parse_mesh_ipv4_pair(trimmed) {
        return Ok(format!("10.123.{hi}.{lo}"));
    }
    Err(StoreError::InvalidInput(format!(
        "无效的 Mesh IP `{trimmed}`，请填写 10.123.45.x（如 10.123.45.4）或直接填尾号（如 4）"
    )))
}

pub(super) fn allocate_next_mesh_ip_sync(conn: &Connection) -> Result<String, StoreError> {
    let mut stmt = conn
        .prepare("SELECT mesh_ip FROM devices WHERE mesh_ip IS NOT NULL")
        .map_err(map_sqlite_err)?;
    let mut used = std::collections::HashSet::<(u8, u8)>::new();
    let rows = stmt
        .query_map([], |r| r.get::<_, String>(0))
        .map_err(map_sqlite_err)?;
    for row in rows {
        let ip_str = row.map_err(map_sqlite_err)?;
        if let Some(pair) = parse_mesh_ipv4_pair(&ip_str) {
            used.insert(pair);
        }
    }
    drop(stmt);

    for (hi, lo) in mesh_ipv4_pool_iter() {
        if !used.contains(&(hi, lo)) {
            return Ok(format!("10.123.{hi}.{lo}"));
        }
    }
    Err(StoreError::Conflict(
        "virtual mesh IPv4 pool (10.123.0.0/16) is exhausted".into(),
    ))
}

pub(super) fn parse_endpoint_addrs_json(raw: Option<String>, online: bool) -> Vec<SocketAddr> {
    if !online {
        return Vec::new();
    }
    raw.and_then(|s| serde_json::from_str::<Vec<SocketAddr>>(&s).ok())
        .unwrap_or_default()
}

pub(super) fn parse_endpoint_relay_url(raw: Option<String>, online: bool) -> Option<String> {
    if !online {
        return None;
    }
    raw.map(|s| s.trim().to_owned()).filter(|s| !s.is_empty())
}

pub(super) fn read_device_row(row: &rusqlite::Row<'_>) -> Result<DeviceRecord, rusqlite::Error> {
    let caps_raw: String = row.get(7)?;
    let capabilities: DeviceCapabilitiesDto =
        serde_json::from_str(&caps_raw).unwrap_or_default();
    let revoked_raw: Option<String> = row.get(8)?;
    let created_raw: String = row.get(9)?;
    let last_seen_raw: String = row.get(10)?;
    let machine_id: Option<String> = row.get(11)?;
    let mesh_ip: Option<String> = row.get(12)?;
    let mesh_domain: Option<String> = row.get("mesh_domain").unwrap_or(None);
    Ok(DeviceRecord {
        node_id: row.get(0)?,
        account_id: row.get(1)?,
        name: row.get(2)?,
        mesh_ip,
        mesh_domain,
        legacy_device_id: row.get(3)?,
        machine_id,
        os: row.get(4)?,
        arch: row.get(5)?,
        app_version: row.get(6)?,
        capabilities,
        revoked_at: revoked_raw
            .and_then(|s| DateTime::parse_from_rfc3339(&s).ok())
            .map(|dt| dt.with_timezone(&Utc)),
        created_at: DateTime::parse_from_rfc3339(&created_raw)
            .map(|dt| dt.with_timezone(&Utc))
            .unwrap_or_else(|_| Utc::now()),
        last_seen_at: DateTime::parse_from_rfc3339(&last_seen_raw)
            .map(|dt| dt.with_timezone(&Utc))
            .unwrap_or_else(|_| Utc::now()),
    })
}

fn pair_mode_to_str(mode: PairInviteMode) -> &'static str {
    match mode {
        PairInviteMode::PeerGrant => "peer_grant",
        PairInviteMode::SameOwner => "same_owner",
    }
}

fn pair_mode_from_str(raw: &str) -> PairInviteMode {
    match raw.trim() {
        "same_owner" => PairInviteMode::SameOwner,
        _ => PairInviteMode::PeerGrant,
    }
}

#[allow(clippy::too_many_arguments)]
fn update_existing_device_sync(
    conn: &Connection,
    node_id: &str,
    name: &str,
    legacy_device_id: Option<&str>,
    machine_id: Option<&str>,
    os: &str,
    arch: &str,
    app_version: &str,
    caps_json: &str,
    now: &str,
) -> Result<(), StoreError> {
    conn.execute(
        "UPDATE devices
         SET name = CASE WHEN name_customized = 1 THEN name ELSE ?2 END,
             legacy_device_id = COALESCE(?3, legacy_device_id),
             machine_id = COALESCE(?4, machine_id),
             os = ?5,
             arch = ?6,
             app_version = ?7,
             capabilities_json = ?8,
             last_seen_at = ?9
         WHERE node_id = ?1",
        params![
            node_id,
            name,
            legacy_device_id,
            machine_id,
            os,
            arch,
            app_version,
            caps_json,
            now,
        ],
    )
    .map_err(map_sqlite_err)?;
    let current_mesh_ip: Option<String> = conn
        .query_row(
            "SELECT mesh_ip FROM devices WHERE node_id = ?1",
            params![node_id],
            |r| r.get(0),
        )
        .optional()
        .map_err(map_sqlite_err)?
        .flatten();
    if current_mesh_ip.as_deref().map(str::trim).unwrap_or("").is_empty() {
        let allocated = allocate_next_mesh_ip_sync(conn)?;
        conn.execute(
            "UPDATE devices SET mesh_ip = ?2 WHERE node_id = ?1",
            params![node_id, allocated],
        )
        .map_err(map_sqlite_err)?;
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn insert_device_sync(
    conn: &Connection,
    node_id: &str,
    account_id: &str,
    name: &str,
    legacy_device_id: Option<&str>,
    machine_id: Option<&str>,
    os: &str,
    arch: &str,
    app_version: &str,
    caps_json: &str,
    now: &str,
    audit_action: &str,
) -> Result<(), StoreError> {
    let mesh_ip = allocate_next_mesh_ip_sync(conn)?;
    conn.execute(
        "INSERT INTO devices (
            node_id, account_id, name, mesh_ip, legacy_device_id, machine_id, os, arch, app_version,
            capabilities_json, revoked_at, created_at, last_seen_at
        ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, NULL, ?11, ?11)",
        params![
            node_id,
            account_id,
            name,
            mesh_ip,
            legacy_device_id,
            machine_id,
            os,
            arch,
            app_version,
            caps_json,
            now,
        ],
    )
    .map_err(map_sqlite_err)?;
    let detail = serde_json::json!({
        "account_id": account_id,
        "name": name,
        "mesh_ip": mesh_ip,
        "machine_id": machine_id,
    });
    let _ = conn.execute(
        "INSERT INTO audit_logs (actor_node_id, action, target, detail_json, created_at)
         VALUES (?1, ?2, ?1, ?3, ?4)",
        params![node_id, audit_action, detail.to_string(), now],
    );
    Ok(())
}

/// When a reinstalled device authenticates into the SAME account with the SAME `machine_id`,
/// automatically revoke any offline older device records for that `(account_id, machine_id)`
/// and migrate their group memberships cleanly to the new `node_id`.
fn supersede_offline_same_machine_devices_tx(
    conn: &Connection,
    account_id: &str,
    new_node_id: &str,
    machine_id: Option<&str>,
    now: &str,
) -> Result<(), StoreError> {
    let Some(mid) = machine_id.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(());
    };
    let mut stmt = conn
        .prepare(
            "SELECT d.node_id
             FROM devices d
             LEFT JOIN device_endpoints e ON e.node_id = d.node_id
             WHERE d.account_id = ?1
               AND d.machine_id = ?2
               AND d.node_id != ?3
               AND d.revoked_at IS NULL
               AND (e.expires_at IS NULL OR e.expires_at <= ?4)",
        )
        .map_err(map_sqlite_err)?;
    let stale_ids: Vec<String> = stmt
        .query_map(params![account_id, mid, new_node_id, now], |r| r.get(0))
        .map_err(map_sqlite_err)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(map_sqlite_err)?;
    drop(stmt);

    for old_node_id in stale_ids {
        conn.execute(
            "UPDATE devices SET revoked_at = ?2, mesh_ip = NULL WHERE node_id = ?1 AND revoked_at IS NULL",
            params![old_node_id, now],
        )
        .map_err(map_sqlite_err)?;
        conn.execute(
            "DELETE FROM device_endpoints WHERE node_id = ?1",
            params![old_node_id],
        )
        .map_err(map_sqlite_err)?;
        conn.execute(
            "DELETE FROM relay_nodes WHERE node_id = ?1",
            params![old_node_id],
        )
        .map_err(map_sqlite_err)?;
        conn.execute(
            "UPDATE control_sessions
             SET status = 'revoked', closed_at = COALESCE(closed_at, ?2)
             WHERE (host_node_id = ?1 OR controller_node_id = ?1) AND status = 'active'",
            params![old_node_id, now],
        )
        .map_err(map_sqlite_err)?;

        let mut gstmt = conn
            .prepare(
                "SELECT group_id, role, speak_policy FROM group_members WHERE node_id = ?1",
            )
            .map_err(map_sqlite_err)?;
        let memberships: Vec<(String, String, String)> = gstmt
            .query_map(params![old_node_id], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?))
            })
            .map_err(map_sqlite_err)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(map_sqlite_err)?;
        drop(gstmt);

        for (gid, role, speak_policy) in memberships {
            conn.execute(
                "INSERT INTO group_members (group_id, node_id, role, speak_policy, joined_at)
                 VALUES (?1, ?2, ?3, ?4, ?5)
                 ON CONFLICT(group_id, node_id) DO UPDATE SET
                   role = CASE WHEN excluded.role = 'owner' THEN 'owner' ELSE group_members.role END",
                params![gid, new_node_id, role, speak_policy, now],
            )
            .map_err(map_sqlite_err)?;
            if role == "owner" {
                conn.execute(
                    "UPDATE groups SET owner_node_id = ?2, updated_at = ?3
                     WHERE id = ?1 AND owner_node_id = ?4",
                    params![gid, new_node_id, now, old_node_id],
                )
                .map_err(map_sqlite_err)?;
            }
            conn.execute(
                "DELETE FROM group_agents WHERE group_id = ?1 AND node_id = ?2",
                params![gid, old_node_id],
            )
            .map_err(map_sqlite_err)?;
            conn.execute(
                "DELETE FROM group_members WHERE group_id = ?1 AND node_id = ?2",
                params![gid, old_node_id],
            )
            .map_err(map_sqlite_err)?;
        }

        let detail = serde_json::json!({
            "superseded_node_id": old_node_id,
            "machine_id": mid,
            "account_id": account_id,
        });
        let _ = conn.execute(
            "INSERT INTO audit_logs (actor_node_id, action, target, detail_json, created_at)
             VALUES (?1, 'device.superseded_reinstall', ?2, ?3, ?4)",
            params![new_node_id, old_node_id, detail.to_string(), now],
        );
    }
    Ok(())
}

fn fetch_device_sync(conn: &Connection, node_id: &str) -> Result<Option<DeviceRecord>, StoreError> {
    conn.query_row(
        "SELECT node_id, account_id, name, legacy_device_id, os, arch, app_version,
                capabilities_json, revoked_at, created_at, last_seen_at, machine_id, mesh_ip,
                mesh_domain
         FROM devices WHERE node_id = ?1",
        params![node_id],
        read_device_row,
    )
    .optional()
    .map_err(map_sqlite_err)
}

fn read_account_row(row: &rusqlite::Row<'_>) -> Result<AccountRecord, StoreError> {
    let id: String = row.get(0).map_err(map_sqlite_err)?;
    let handle: String = row.get(1).map_err(map_sqlite_err)?;
    let password_hash: String = row.get(2).map_err(map_sqlite_err)?;
    let auth_kind: String = row.get(3).map_err(map_sqlite_err)?;
    let email: Option<String> = row.get(4).map_err(map_sqlite_err)?;
    let email_verified_raw: Option<String> = row.get(5).map_err(map_sqlite_err)?;
    let display_name: Option<String> = row.get(6).map_err(map_sqlite_err)?;
    let avatar_url: Option<String> = row.get(7).map_err(map_sqlite_err)?;
    let created_raw: String = row.get(8).map_err(map_sqlite_err)?;
    let disabled_raw: Option<String> = row.get(9).map_err(map_sqlite_err)?;
    Ok(AccountRecord {
        id,
        handle,
        password_hash,
        auth_kind,
        email,
        email_verified_at: parse_opt_dt(email_verified_raw)?,
        display_name,
        avatar_url,
        created_at: parse_dt(&created_raw)?,
        disabled_at: parse_opt_dt(disabled_raw)?,
    })
}

fn sanitize_handle_candidate(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len().min(40));
    for ch in raw.trim().to_ascii_lowercase().chars() {
        if ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | '-') {
            out.push(ch);
            if out.len() >= 40 {
                break;
            }
        }
    }
    let trimmed = out.trim_matches(|c| matches!(c, '.' | '_' | '-'));
    if trimmed.is_empty() {
        "user".to_owned()
    } else {
        trimmed.to_owned()
    }
}

fn allocate_unique_handle_sync(
    conn: &Connection,
    preferred: Option<&str>,
    email: Option<&str>,
) -> Result<String, StoreError> {
    let seed = preferred
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| email.and_then(|e| e.split('@').next()))
        .unwrap_or("user");
    let base = sanitize_handle_candidate(seed);
    let exists = |candidate: &str| -> Result<bool, StoreError> {
        conn.query_row(
            "SELECT 1 FROM accounts WHERE handle = ?1",
            params![candidate],
            |r| r.get::<_, i64>(0),
        )
        .optional()
        .map_err(map_sqlite_err)
        .map(|opt| opt.is_some())
    };
    if !exists(&base)? {
        return Ok(base);
    }
    for _ in 0..32 {
        let suffix = &Uuid::new_v4().simple().to_string()[..6];
        let candidate = format!("{base}_{suffix}");
        if !exists(&candidate)? {
            return Ok(candidate);
        }
    }
    Ok(format!("user_{}", &Uuid::new_v4().simple().to_string()[..12]))
}

#[async_trait]
impl HubStore for SqliteHubStore {
    async fn create_account(
        &self,
        id: &str,
        handle: &str,
        password_hash: &str,
    ) -> Result<AccountRecord, StoreError> {
        self.create_account_with_profile(CreateAccountProfileInput {
            id: id.to_owned(),
            handle: Some(handle.to_owned()),
            password_hash: password_hash.to_owned(),
            email: None,
            email_verified: false,
            display_name: None,
            avatar_url: None,
        })
        .await
    }

    async fn create_account_with_profile(
        &self,
        input: CreateAccountProfileInput,
    ) -> Result<AccountRecord, StoreError> {
        let hub_sk = self.hub_signing_key();
        self.run(move |conn| {
            let now = Utc::now();
            let now_str = now.to_rfc3339();
            let tx = conn.transaction().map_err(map_sqlite_err)?;
            let handle = match input
                .handle
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                Some(explicit) => explicit.to_owned(),
                None => allocate_unique_handle_sync(&tx, None, input.email.as_deref())?,
            };
            let clean_email = input
                .email
                .as_deref()
                .map(|e| e.trim().to_ascii_lowercase())
                .filter(|e| !e.is_empty());
            let email_verified_at = if clean_email.is_some() && input.email_verified {
                Some(now_str.clone())
            } else {
                None
            };
            let inserted = tx.execute(
                "INSERT INTO accounts (
                    id, handle, password_hash, auth_kind, email, email_verified_at,
                    display_name, avatar_url, created_at, disabled_at
                 ) VALUES (?1, ?2, ?3, 'password', ?4, ?5, ?6, ?7, ?8, NULL)",
                params![
                    input.id,
                    handle,
                    input.password_hash,
                    clean_email,
                    email_verified_at,
                    input.display_name,
                    input.avatar_url,
                    now_str
                ],
            );
            match inserted {
                Ok(_) => {
                    // Every registered account owns exactly one dedicated Mesh group
                    // with a fixed reusable MG-... invite code right from registration.
                    super::sqlite_mesh_groups::ensure_account_default_mesh_group_sync(
                        &tx,
                        &input.id,
                        None,
                        &now_str,
                        hub_sk.as_ref(),
                    )?;
                    tx.commit().map_err(map_sqlite_err)?;
                    Ok(AccountRecord {
                        id: input.id,
                        handle,
                        password_hash: input.password_hash,
                        auth_kind: "password".into(),
                        email: clean_email,
                        email_verified_at: email_verified_at.map(|_| now),
                        display_name: input.display_name,
                        avatar_url: input.avatar_url,
                        created_at: now,
                        disabled_at: None,
                    })
                }
                Err(rusqlite::Error::SqliteFailure(err, ref msg))
                    if err.extended_code == rusqlite::ffi::SQLITE_CONSTRAINT_UNIQUE
                        || err.code == rusqlite::ErrorCode::ConstraintViolation =>
                {
                    let detail = msg.as_deref().unwrap_or("");
                    if detail.contains("email") {
                        Err(StoreError::Conflict("该邮箱已注册，请直接登录".into()))
                    } else {
                        Err(StoreError::Conflict(format!(
                            "account handle '{handle}' already exists"
                        )))
                    }
                }
                Err(e) => Err(map_sqlite_err(e)),
            }
        })
        .await
    }

    async fn get_account_by_handle(&self, handle: &str) -> Result<Option<AccountRecord>, StoreError> {
        let handle = handle.to_owned();
        self.run(move |conn| {
            let mut stmt = conn
                .prepare(
                    "SELECT id, handle, password_hash, auth_kind, email, email_verified_at,
                            display_name, avatar_url, created_at, disabled_at
                     FROM accounts WHERE handle = ?1",
                )
                .map_err(map_sqlite_err)?;
            let mut rows = stmt.query(params![handle]).map_err(map_sqlite_err)?;
            match rows.next().map_err(map_sqlite_err)? {
                Some(row) => Ok(Some(read_account_row(row)?)),
                None => Ok(None),
            }
        })
        .await
    }

    async fn get_account_by_email(&self, email: &str) -> Result<Option<AccountRecord>, StoreError> {
        let email = email.trim().to_ascii_lowercase();
        self.run(move |conn| {
            let mut stmt = conn
                .prepare(
                    "SELECT id, handle, password_hash, auth_kind, email, email_verified_at,
                            display_name, avatar_url, created_at, disabled_at
                     FROM accounts WHERE email = ?1",
                )
                .map_err(map_sqlite_err)?;
            let mut rows = stmt.query(params![email]).map_err(map_sqlite_err)?;
            match rows.next().map_err(map_sqlite_err)? {
                Some(row) => Ok(Some(read_account_row(row)?)),
                None => Ok(None),
            }
        })
        .await
    }

    async fn get_account_by_handle_or_email(
        &self,
        identifier: &str,
    ) -> Result<Option<AccountRecord>, StoreError> {
        let ident = identifier.trim().to_ascii_lowercase();
        self.run(move |conn| {
            let mut stmt = conn
                .prepare(
                    "SELECT id, handle, password_hash, auth_kind, email, email_verified_at,
                            display_name, avatar_url, created_at, disabled_at
                     FROM accounts WHERE handle = ?1 OR email = ?1
                     LIMIT 1",
                )
                .map_err(map_sqlite_err)?;
            let mut rows = stmt.query(params![ident]).map_err(map_sqlite_err)?;
            match rows.next().map_err(map_sqlite_err)? {
                Some(row) => Ok(Some(read_account_row(row)?)),
                None => Ok(None),
            }
        })
        .await
    }

    async fn get_account_by_id(&self, id: &str) -> Result<Option<AccountRecord>, StoreError> {
        let id = id.to_owned();
        self.run(move |conn| {
            let mut stmt = conn
                .prepare(
                    "SELECT id, handle, password_hash, auth_kind, email, email_verified_at,
                            display_name, avatar_url, created_at, disabled_at
                     FROM accounts WHERE id = ?1",
                )
                .map_err(map_sqlite_err)?;
            let mut rows = stmt.query(params![id]).map_err(map_sqlite_err)?;
            match rows.next().map_err(map_sqlite_err)? {
                Some(row) => Ok(Some(read_account_row(row)?)),
                None => Ok(None),
            }
        })
        .await
    }

    async fn create_email_verification_code(
        &self,
        email: &str,
        purpose: &str,
        code_hash: &str,
        now: DateTime<Utc>,
        expires_at: DateTime<Utc>,
        cooldown_secs: u64,
    ) -> Result<Option<u64>, StoreError> {
        let email = email.trim().to_ascii_lowercase();
        let purpose = purpose.trim().to_ascii_lowercase();
        let code_hash = code_hash.to_owned();
        self.run(move |conn| {
            let now_str = now.to_rfc3339();
            let exp_str = expires_at.to_rfc3339();
            let tx = conn.transaction().map_err(map_sqlite_err)?;
            let last_created: Option<String> = tx
                .query_row(
                    "SELECT created_at FROM email_verification_codes
                     WHERE email = ?1
                     ORDER BY created_at DESC LIMIT 1",
                    params![email],
                    |r| r.get(0),
                )
                .optional()
                .map_err(map_sqlite_err)?;
            if let Some(last_raw) = last_created {
                if let Ok(last_dt) = parse_dt(&last_raw) {
                    let elapsed = (now - last_dt).num_seconds();
                    if elapsed >= 0 && (elapsed as u64) < cooldown_secs {
                        let remaining = cooldown_secs - (elapsed as u64);
                        return Ok(Some(remaining.max(1)));
                    }
                }
            }
            // Invalidate previous unconsumed codes for this email so only the newest code works.
            tx.execute(
                "UPDATE email_verification_codes
                 SET consumed_at = ?2
                 WHERE email = ?1 AND consumed_at IS NULL",
                params![email, now_str],
            )
            .map_err(map_sqlite_err)?;
            let id = format!("evc_{}", &Uuid::new_v4().simple().to_string()[..16]);
            tx.execute(
                "INSERT INTO email_verification_codes
                 (id, email, purpose, code_hash, attempts, expires_at, consumed_at, created_at)
                 VALUES (?1, ?2, ?3, ?4, 0, ?5, NULL, ?6)",
                params![id, email, purpose, code_hash, exp_str, now_str],
            )
            .map_err(map_sqlite_err)?;
            tx.commit().map_err(map_sqlite_err)?;
            Ok(None)
        })
        .await
    }

    async fn verify_and_consume_email_code(
        &self,
        email: &str,
        purpose: Option<&str>,
        code_hash: &str,
        now: DateTime<Utc>,
        max_attempts: u32,
    ) -> Result<bool, StoreError> {
        let email = email.trim().to_ascii_lowercase();
        let purpose = purpose.map(|p| p.trim().to_ascii_lowercase());
        let code_hash = code_hash.to_owned();
        self.run(move |conn| {
            let now_str = now.to_rfc3339();
            let tx = conn.transaction().map_err(map_sqlite_err)?;
            let row: Option<(String, String, i64, String, String)> = tx
                .query_row(
                    "SELECT id, code_hash, attempts, expires_at, purpose
                     FROM email_verification_codes
                     WHERE email = ?1 AND consumed_at IS NULL
                     ORDER BY created_at DESC LIMIT 1",
                    params![email],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
                )
                .optional()
                .map_err(map_sqlite_err)?;
            let Some((id, expected_hash, attempts, exp_raw, stored_purpose)) = row else {
                return Ok(false);
            };
            if let Some(ref want_purpose) = purpose {
                // Allow a "login" code to be used for "login" and a "register" code for "register",
                // while also allowing a "register" code in unified email login if needed.
                if want_purpose != &stored_purpose
                    && !(want_purpose == "login" && stored_purpose == "register")
                {
                    return Ok(false);
                }
            }
            let exp = parse_dt(&exp_raw)?;
            if exp <= now || attempts as u32 >= max_attempts {
                tx.execute(
                    "UPDATE email_verification_codes SET consumed_at = ?2 WHERE id = ?1",
                    params![id, now_str],
                )
                .map_err(map_sqlite_err)?;
                tx.commit().map_err(map_sqlite_err)?;
                return Ok(false);
            }
            if crate::auth::constant_time_eq_secret(&code_hash, &expected_hash) {
                tx.execute(
                    "UPDATE email_verification_codes SET consumed_at = ?2 WHERE id = ?1",
                    params![id, now_str],
                )
                .map_err(map_sqlite_err)?;
                tx.commit().map_err(map_sqlite_err)?;
                Ok(true)
            } else {
                let next_attempts = attempts + 1;
                if next_attempts as u32 >= max_attempts {
                    tx.execute(
                        "UPDATE email_verification_codes
                         SET attempts = ?2, consumed_at = ?3
                         WHERE id = ?1",
                        params![id, next_attempts, now_str],
                    )
                    .map_err(map_sqlite_err)?;
                } else {
                    tx.execute(
                        "UPDATE email_verification_codes SET attempts = ?2 WHERE id = ?1",
                        params![id, next_attempts],
                    )
                    .map_err(map_sqlite_err)?;
                }
                tx.commit().map_err(map_sqlite_err)?;
                Ok(false)
            }
        })
        .await
    }

    async fn find_or_create_email_account(
        &self,
        email: &str,
        preferred_handle: Option<String>,
        password_hash: Option<String>,
        allow_register: bool,
    ) -> Result<AccountRecord, StoreError> {
        let email = email.trim().to_ascii_lowercase();
        let hub_sk = self.hub_signing_key();
        self.run(move |conn| {
            let now = Utc::now();
            let now_str = now.to_rfc3339();
            let tx = conn.transaction().map_err(map_sqlite_err)?;
            let existing: Option<AccountRecord> = {
                let mut stmt = tx
                    .prepare(
                        "SELECT id, handle, password_hash, auth_kind, email, email_verified_at,
                                display_name, avatar_url, created_at, disabled_at
                         FROM accounts WHERE email = ?1",
                    )
                    .map_err(map_sqlite_err)?;
                let mut rows = stmt.query(params![email]).map_err(map_sqlite_err)?;
                match rows.next().map_err(map_sqlite_err)? {
                    Some(row) => Some(read_account_row(row)?),
                    None => None,
                }
            };
            if let Some(mut acc) = existing {
                if acc.disabled_at.is_some() {
                    return Err(StoreError::Forbidden("该账号已被管理员禁用".into()));
                }
                if acc.email_verified_at.is_none() {
                    tx.execute(
                        "UPDATE accounts SET email_verified_at = ?2 WHERE id = ?1",
                        params![acc.id, now_str],
                    )
                    .map_err(map_sqlite_err)?;
                    acc.email_verified_at = Some(now);
                }
                super::sqlite_mesh_groups::ensure_account_default_mesh_group_sync(
                    &tx,
                    &acc.id,
                    None,
                    &now_str,
                    hub_sk.as_ref(),
                )?;
                tx.commit().map_err(map_sqlite_err)?;
                return Ok(acc);
            }

            if !allow_register {
                return Err(StoreError::Forbidden(
                    "该邮箱尚未注册，且当前 Hub 已关闭自动注册".into(),
                ));
            }
            let handle =
                allocate_unique_handle_sync(&tx, preferred_handle.as_deref(), Some(&email))?;
            let id = format!("acc_{}", &Uuid::new_v4().simple().to_string()[..16]);
            let pw_hash = password_hash.unwrap_or_default();
            tx.execute(
                "INSERT INTO accounts (
                    id, handle, password_hash, auth_kind, email, email_verified_at,
                    display_name, avatar_url, created_at, disabled_at
                 ) VALUES (?1, ?2, ?3, 'password', ?4, ?5, NULL, NULL, ?6, NULL)",
                params![id, handle, pw_hash, email, now_str, now_str],
            )
            .map_err(map_sqlite_err)?;
            super::sqlite_mesh_groups::ensure_account_default_mesh_group_sync(
                &tx,
                &id,
                None,
                &now_str,
                hub_sk.as_ref(),
            )?;
            tx.commit().map_err(map_sqlite_err)?;
            Ok(AccountRecord {
                id,
                handle,
                password_hash: pw_hash,
                auth_kind: "password".into(),
                email: Some(email),
                email_verified_at: Some(now),
                display_name: None,
                avatar_url: None,
                created_at: now,
                disabled_at: None,
            })
        })
        .await
    }

    async fn find_or_create_oauth_account(
        &self,
        input: OAuthUpsertAccountInput,
    ) -> Result<AccountRecord, StoreError> {
        let hub_sk = self.hub_signing_key();
        self.run(move |conn| {
            let now = Utc::now();
            let now_str = now.to_rfc3339();
            let provider = input.provider.trim().to_ascii_lowercase();
            let provider_user_id = input.provider_user_id.trim().to_owned();
            let clean_email = input
                .email
                .as_deref()
                .map(|e| e.trim().to_ascii_lowercase())
                .filter(|e| !e.is_empty());

            let tx = conn.transaction().map_err(map_sqlite_err)?;

            // 1. Existing identity match by (provider, provider_user_id)
            let linked_account_id: Option<String> = tx
                .query_row(
                    "SELECT account_id FROM account_identities
                     WHERE provider = ?1 AND provider_user_id = ?2",
                    params![provider, provider_user_id],
                    |r| r.get(0),
                )
                .optional()
                .map_err(map_sqlite_err)?;

            if let Some(acc_id) = linked_account_id {
                let mut acc = {
                    let mut stmt = tx
                        .prepare(
                            "SELECT id, handle, password_hash, auth_kind, email, email_verified_at,
                                    display_name, avatar_url, created_at, disabled_at
                             FROM accounts WHERE id = ?1",
                        )
                        .map_err(map_sqlite_err)?;
                    let mut rows = stmt.query(params![acc_id]).map_err(map_sqlite_err)?;
                    rows.next()
                        .map_err(map_sqlite_err)?
                        .map(read_account_row)
                        .transpose()?
                        .ok_or_else(|| StoreError::NotFound("linked account missing".into()))?
                };
                if acc.disabled_at.is_some() {
                    return Err(StoreError::Forbidden("该账号已被管理员禁用".into()));
                }
                tx.execute(
                    "UPDATE account_identities
                     SET email = COALESCE(?3, email),
                         display_name = COALESCE(?4, display_name),
                         avatar_url = COALESCE(?5, avatar_url),
                         updated_at = ?6
                     WHERE provider = ?1 AND provider_user_id = ?2",
                    params![
                        provider,
                        provider_user_id,
                        clean_email,
                        input.display_name,
                        input.avatar_url,
                        now_str
                    ],
                )
                .map_err(map_sqlite_err)?;
                if acc.display_name.is_none() && input.display_name.is_some() {
                    tx.execute(
                        "UPDATE accounts SET display_name = ?2 WHERE id = ?1",
                        params![acc.id, input.display_name],
                    )
                    .map_err(map_sqlite_err)?;
                    acc.display_name = input.display_name;
                }
                if acc.avatar_url.is_none() && input.avatar_url.is_some() {
                    tx.execute(
                        "UPDATE accounts SET avatar_url = ?2 WHERE id = ?1",
                        params![acc.id, input.avatar_url],
                    )
                    .map_err(map_sqlite_err)?;
                    acc.avatar_url = input.avatar_url;
                }
                super::sqlite_mesh_groups::ensure_account_default_mesh_group_sync(
                    &tx,
                    &acc.id,
                    None,
                    &now_str,
                    hub_sk.as_ref(),
                )?;
                tx.commit().map_err(map_sqlite_err)?;
                return Ok(acc);
            }

            // 2. Match existing account by verified email (safe automatic account linking)
            if input.email_verified {
                if let Some(ref em) = clean_email {
                    let existing_by_email: Option<AccountRecord> = {
                        let mut stmt = tx
                            .prepare(
                                "SELECT id, handle, password_hash, auth_kind, email, email_verified_at,
                                        display_name, avatar_url, created_at, disabled_at
                                 FROM accounts WHERE email = ?1",
                            )
                            .map_err(map_sqlite_err)?;
                        let mut rows = stmt.query(params![em]).map_err(map_sqlite_err)?;
                        match rows.next().map_err(map_sqlite_err)? {
                            Some(row) => Some(read_account_row(row)?),
                            None => None,
                        }
                    };
                    if let Some(mut acc) = existing_by_email {
                        if acc.disabled_at.is_some() {
                            return Err(StoreError::Forbidden("该账号已被管理员禁用".into()));
                        }
                        let ident_id =
                            format!("oid_{}", &Uuid::new_v4().simple().to_string()[..16]);
                        tx.execute(
                            "INSERT INTO account_identities (
                                id, account_id, provider, provider_user_id, email,
                                display_name, avatar_url, created_at, updated_at
                             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?8)",
                            params![
                                ident_id,
                                acc.id,
                                provider,
                                provider_user_id,
                                em,
                                input.display_name,
                                input.avatar_url,
                                now_str
                            ],
                        )
                        .map_err(map_sqlite_err)?;
                        if acc.email_verified_at.is_none() {
                            tx.execute(
                                "UPDATE accounts SET email_verified_at = ?2 WHERE id = ?1",
                                params![acc.id, now_str],
                            )
                            .map_err(map_sqlite_err)?;
                            acc.email_verified_at = Some(now);
                        }
                        if acc.display_name.is_none() && input.display_name.is_some() {
                            tx.execute(
                                "UPDATE accounts SET display_name = ?2 WHERE id = ?1",
                                params![acc.id, input.display_name],
                            )
                            .map_err(map_sqlite_err)?;
                            acc.display_name = input.display_name;
                        }
                        if acc.avatar_url.is_none() && input.avatar_url.is_some() {
                            tx.execute(
                                "UPDATE accounts SET avatar_url = ?2 WHERE id = ?1",
                                params![acc.id, input.avatar_url],
                            )
                            .map_err(map_sqlite_err)?;
                            acc.avatar_url = input.avatar_url;
                        }
                        super::sqlite_mesh_groups::ensure_account_default_mesh_group_sync(
                            &tx,
                            &acc.id,
                            None,
                            &now_str,
                            hub_sk.as_ref(),
                        )?;
                        tx.commit().map_err(map_sqlite_err)?;
                        return Ok(acc);
                    }
                }
            }

            // 3. Create brand new account & bind OAuth identity
            if !input.allow_register {
                return Err(StoreError::Forbidden(
                    "该第三方账号尚未绑定且当前 Hub 已关闭自动注册".into(),
                ));
            }
            let handle = allocate_unique_handle_sync(
                &tx,
                input.preferred_handle.as_deref(),
                clean_email.as_deref(),
            )?;
            let acc_id = format!("acc_{}", &Uuid::new_v4().simple().to_string()[..16]);
            let verified_email = if input.email_verified {
                clean_email.clone()
            } else {
                None
            };
            let email_verified_at_str = verified_email.as_ref().map(|_| now_str.clone());
            tx.execute(
                "INSERT INTO accounts (
                    id, handle, password_hash, auth_kind, email, email_verified_at,
                    display_name, avatar_url, created_at, disabled_at
                 ) VALUES (?1, ?2, '', 'password', ?3, ?4, ?5, ?6, ?7, NULL)",
                params![
                    acc_id,
                    handle,
                    verified_email,
                    email_verified_at_str,
                    input.display_name,
                    input.avatar_url,
                    now_str
                ],
            )
            .map_err(map_sqlite_err)?;
            let ident_id = format!("oid_{}", &Uuid::new_v4().simple().to_string()[..16]);
            tx.execute(
                "INSERT INTO account_identities (
                    id, account_id, provider, provider_user_id, email,
                    display_name, avatar_url, created_at, updated_at
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?8)",
                params![
                    ident_id,
                    acc_id,
                    provider,
                    provider_user_id,
                    clean_email,
                    input.display_name,
                    input.avatar_url,
                    now_str
                ],
            )
            .map_err(map_sqlite_err)?;
            super::sqlite_mesh_groups::ensure_account_default_mesh_group_sync(
                &tx,
                &acc_id,
                None,
                &now_str,
                hub_sk.as_ref(),
            )?;
            tx.commit().map_err(map_sqlite_err)?;
            Ok(AccountRecord {
                id: acc_id,
                handle,
                password_hash: String::new(),
                auth_kind: "password".into(),
                email: verified_email,
                email_verified_at: email_verified_at_str.map(|_| now),
                display_name: input.display_name,
                avatar_url: input.avatar_url,
                created_at: now,
                disabled_at: None,
            })
        })
        .await
    }

    async fn create_session(
        &self,
        token_hash: &str,
        account_id: &str,
        expires_at: DateTime<Utc>,
    ) -> Result<(), StoreError> {
        let token_hash = token_hash.to_owned();
        let account_id = account_id.to_owned();
        let exp = expires_at.to_rfc3339();
        self.run(move |conn| {
            let now = Utc::now().to_rfc3339();
            conn.execute(
                "INSERT INTO account_sessions (token_hash, account_id, expires_at, created_at)
                 VALUES (?1, ?2, ?3, ?4)",
                params![token_hash, account_id, exp, now],
            )
            .map_err(map_sqlite_err)?;
            Ok(())
        })
        .await
    }

    async fn get_account_by_session(
        &self,
        token_hash: &str,
        now: DateTime<Utc>,
    ) -> Result<Option<AccountRecord>, StoreError> {
        let token_hash = token_hash.to_owned();
        self.run(move |conn| {
            let mut stmt = conn
                .prepare(
                    "SELECT a.id, a.handle, a.password_hash, a.auth_kind, a.email,
                            a.email_verified_at, a.display_name, a.avatar_url, a.created_at,
                            a.disabled_at, s.expires_at
                     FROM account_sessions s
                     JOIN accounts a ON a.id = s.account_id
                     WHERE s.token_hash = ?1",
                )
                .map_err(map_sqlite_err)?;
            let mut rows = stmt.query(params![token_hash]).map_err(map_sqlite_err)?;
            let Some(row) = rows.next().map_err(map_sqlite_err)? else {
                return Ok(None);
            };
            let exp_raw: String = row.get(10).map_err(map_sqlite_err)?;
            let exp = parse_dt(&exp_raw)?;
            let acc = read_account_row(row)?;
            if exp <= now || acc.disabled_at.is_some() {
                return Ok(None);
            }
            Ok(Some(acc))
        })
        .await
    }

    async fn delete_session(&self, token_hash: &str) -> Result<(), StoreError> {
        let token_hash = token_hash.to_owned();
        self.run(move |conn| {
            conn.execute(
                "DELETE FROM account_sessions WHERE token_hash = ?1",
                params![token_hash],
            )
            .map_err(map_sqlite_err)?;
            Ok(())
        })
        .await
    }

    async fn upsert_device(&self, input: UpsertDeviceInput) -> Result<DeviceRecord, StoreError> {
        let hub_sk = self.hub_signing_key();
        self.run(move |conn| {
            let now = Utc::now().to_rfc3339();
            let caps_json =
                serde_json::to_string(&input.capabilities).unwrap_or_else(|_| "{}".into());

            let tx = conn.transaction().map_err(map_sqlite_err)?;
            if let Some(existing) = fetch_device_sync(&tx, &input.node_id)? {
                if existing.revoked_at.is_some() {
                    return Err(StoreError::Forbidden(
                        "device has been revoked; generate a new device key".into(),
                    ));
                }
                if existing.account_id != input.account_id {
                    // Seamless anonymous -> password account claim:
                    // If the device is currently bound to an anonymous `device_key` account,
                    // migrate ownership to the authenticated account while preserving all
                    // custom mesh group memberships. Only reject when bound to another real
                    // password account.
                    let existing_auth_kind: Option<String> = tx
                        .query_row(
                            "SELECT auth_kind FROM accounts WHERE id = ?1",
                            params![existing.account_id],
                            |r| r.get(0),
                        )
                        .optional()
                        .map_err(map_sqlite_err)?;
                    if existing_auth_kind.as_deref() != Some("device_key") {
                        return Err(StoreError::Conflict(
                            "node_id is already bound to another account".into(),
                        ));
                    }
                    tx.execute(
                        "UPDATE devices SET account_id = ?2 WHERE node_id = ?1",
                        params![input.node_id, input.account_id],
                    )
                    .map_err(map_sqlite_err)?;
                    tx.execute(
                        "UPDATE mesh_groups SET owner_account_id = ?2, updated_at = ?3
                         WHERE owner_node_id = ?1 AND is_account_default = 0",
                        params![input.node_id, input.account_id, now],
                    )
                    .map_err(map_sqlite_err)?;
                    tx.execute(
                        "UPDATE groups SET owner_account_id = ?2
                         WHERE owner_node_id = ?1 AND is_account_mesh_all = 0",
                        params![input.node_id, input.account_id],
                    )
                    .map_err(map_sqlite_err)?;
                    super::sqlite_groups::merge_account_mesh_all_group_on_account_merge_sync(
                        &tx,
                        &existing.account_id,
                        &input.account_id,
                        &now,
                    )?;
                    tx.execute(
                        "UPDATE pair_invites SET issuer_account_id = ?2
                         WHERE issuer_node_id = ?1",
                        params![input.node_id, input.account_id],
                    )
                    .map_err(map_sqlite_err)?;
                    let claim_detail = serde_json::json!({
                        "from_account_id": existing.account_id,
                        "to_account_id": input.account_id,
                    })
                    .to_string();
                    tx.execute(
                        "INSERT INTO audit_logs (actor_node_id, action, target, detail_json, created_at)
                         VALUES (?1, 'device.claim_account', ?1, ?2, ?3)",
                        params![input.node_id, claim_detail, now],
                    )
                    .map_err(map_sqlite_err)?;
                    // Garbage-collect the now-empty anonymous `device_key` placeholder account
                    // so bound devices don't leave behind 0-device `anon_*` ghosts in Admin UI.
                    let _ = tx.execute(
                        "DELETE FROM accounts
                         WHERE id = ?1
                           AND auth_kind = 'device_key'
                           AND NOT EXISTS (SELECT 1 FROM devices WHERE account_id = ?1)
                           AND NOT EXISTS (SELECT 1 FROM mesh_groups WHERE owner_account_id = ?1)
                           AND NOT EXISTS (SELECT 1 FROM groups WHERE owner_account_id = ?1)
                           AND NOT EXISTS (SELECT 1 FROM pair_invites WHERE issuer_account_id = ?1)",
                        params![existing.account_id],
                    );
                }
                update_existing_device_sync(
                    &tx,
                    &input.node_id,
                    &input.name,
                    input.legacy_device_id.as_deref(),
                    input.machine_id.as_deref(),
                    &input.os,
                    &input.arch,
                    &input.app_version,
                    &caps_json,
                    &now,
                )?;
            } else {
                insert_device_sync(
                    &tx,
                    &input.node_id,
                    &input.account_id,
                    &input.name,
                    input.legacy_device_id.as_deref(),
                    input.machine_id.as_deref(),
                    &input.os,
                    &input.arch,
                    &input.app_version,
                    &caps_json,
                    &now,
                    "device.register",
                )?;
            }
            supersede_offline_same_machine_devices_tx(
                &tx,
                &input.account_id,
                &input.node_id,
                input.machine_id.as_deref(),
                &now,
            )?;
            super::sqlite_groups::ensure_default_groups_for_node_sync(
                &tx,
                &input.node_id,
                &now,
            )?;
            super::sqlite_groups::ensure_account_mesh_all_group_sync(
                &tx,
                &input.node_id,
                &now,
            )?;
            super::sqlite_mesh_groups::ensure_account_default_mesh_group_sync(
                &tx,
                &input.account_id,
                Some(&input.node_id),
                &now,
                hub_sk.as_ref(),
            )?;

            let rec = fetch_device_sync(&tx, &input.node_id)?
                .ok_or_else(|| StoreError::Storage("device missing after upsert".into()))?;
            tx.commit().map_err(map_sqlite_err)?;
            Ok(rec)
        })
        .await
    }

    async fn enroll_anonymous_device(
        &self,
        input: EnrollDeviceInput,
    ) -> Result<DeviceRecord, StoreError> {
        let hub_sk = self.hub_signing_key();
        self.run(move |conn| {
            let now = Utc::now().to_rfc3339();
            let caps_json =
                serde_json::to_string(&input.capabilities).unwrap_or_else(|_| "{}".into());
            let tx = conn.transaction().map_err(map_sqlite_err)?;

            if let Some(existing) = fetch_device_sync(&tx, &input.node_id)? {
                if existing.revoked_at.is_some() {
                    return Err(StoreError::Forbidden(
                        "device has been revoked; generate a new device key".into(),
                    ));
                }
                update_existing_device_sync(
                    &tx,
                    &input.node_id,
                    &input.name,
                    input.legacy_device_id.as_deref(),
                    input.machine_id.as_deref(),
                    &input.os,
                    &input.arch,
                    &input.app_version,
                    &caps_json,
                    &now,
                )?;
            } else {
                let owner_id = format!("own_{}", &Uuid::new_v4().simple().to_string()[..16]);
                let prefix = &input.node_id[..input.node_id.len().min(10)];
                let anon_handle = format!(
                    "anon_{prefix}_{}",
                    &Uuid::new_v4().simple().to_string()[..6]
                );
                tx.execute(
                    "INSERT INTO accounts (id, handle, password_hash, auth_kind, created_at, disabled_at)
                     VALUES (?1, ?2, '!anonymous', 'device_key', ?3, NULL)",
                    params![owner_id, anon_handle, now],
                )
                .map_err(map_sqlite_err)?;
                insert_device_sync(
                    &tx,
                    &input.node_id,
                    &owner_id,
                    &input.name,
                    input.legacy_device_id.as_deref(),
                    input.machine_id.as_deref(),
                    &input.os,
                    &input.arch,
                    &input.app_version,
                    &caps_json,
                    &now,
                    "device.enroll",
                )?;
            }

            super::sqlite_groups::ensure_default_groups_for_node_sync(
                &tx,
                &input.node_id,
                &now,
            )?;
            super::sqlite_groups::ensure_account_mesh_all_group_sync(
                &tx,
                &input.node_id,
                &now,
            )?;

            let record = fetch_device_sync(&tx, &input.node_id)?
                .ok_or_else(|| StoreError::Storage("device missing after enroll".into()))?;
            super::sqlite_mesh_groups::ensure_account_default_mesh_group_sync(
                &tx,
                &record.account_id,
                Some(&record.node_id),
                &now,
                hub_sk.as_ref(),
            )?;
            tx.commit().map_err(map_sqlite_err)?;
            Ok(record)
        })
        .await
    }

    async fn get_device(&self, node_id: &str) -> Result<Option<DeviceRecord>, StoreError> {
        let node_id = node_id.to_owned();
        self.run(move |conn| fetch_device_sync(conn, &node_id)).await
    }

    async fn is_device_active(&self, node_id: &str) -> Result<bool, StoreError> {
        let node_id = node_id.to_owned();
        self.run(move |conn| {
            let exists: Option<i64> = conn
                .query_row(
                    "SELECT 1
                     FROM devices d
                     JOIN accounts a ON a.id = d.account_id
                     WHERE d.node_id = ?1
                       AND d.revoked_at IS NULL
                       AND a.disabled_at IS NULL",
                    params![node_id],
                    |r| r.get(0),
                )
                .optional()
                .map_err(map_sqlite_err)?;
            Ok(exists.is_some())
        })
        .await
    }

    async fn is_account_disabled(&self, account_id: &str) -> Result<bool, StoreError> {
        let account_id = account_id.to_owned();
        self.run(move |conn| {
            let row: Option<Option<String>> = conn
                .query_row(
                    "SELECT disabled_at FROM accounts WHERE id = ?1",
                    params![account_id],
                    |r| r.get(0),
                )
                .optional()
                .map_err(map_sqlite_err)?;
            Ok(match row {
                Some(disabled_at) => disabled_at.is_some(),
                None => true,
            })
        })
        .await
    }

    async fn list_account_nodes(
        &self,
        account_id: &str,
        now: DateTime<Utc>,
    ) -> Result<Vec<NodeWithStatus>, StoreError> {
        let account_id = account_id.to_owned();
        let now_str = now.to_rfc3339();
        self.run(move |conn| {
            let mut stmt = conn
                .prepare(
                    "SELECT d.node_id, d.account_id, d.name, d.legacy_device_id, d.os, d.arch,
                            d.app_version, d.capabilities_json, d.revoked_at, d.created_at,
                            d.last_seen_at, d.machine_id, d.mesh_ip,
                            CASE WHEN e.expires_at IS NOT NULL AND e.expires_at > ?2 THEN 1 ELSE 0 END AS is_online,
                            e.direct_addrs_json, e.relay_url, d.mesh_domain
                     FROM devices d
                     LEFT JOIN device_endpoints e ON e.node_id = d.node_id
                     WHERE d.account_id = ?1 AND d.revoked_at IS NULL
                     ORDER BY d.created_at ASC",
                )
                .map_err(map_sqlite_err)?;
            let rows = stmt
                .query_map(params![account_id, now_str], |r| {
                    let dev = read_device_row(r)?;
                    let online = r.get::<_, i64>(13)? != 0;
                    let direct_addrs = parse_endpoint_addrs_json(r.get(14)?, online);
                    let relay_url = parse_endpoint_relay_url(r.get(15)?, online);
                    Ok(NodeWithStatus {
                        device: dev,
                        online,
                        direct_addrs,
                        relay_url,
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

    async fn update_device_metadata(
        &self,
        node_id: &str,
        name: Option<String>,
        capabilities: Option<DeviceCapabilitiesDto>,
    ) -> Result<DeviceRecord, StoreError> {
        let node_id = node_id.to_owned();
        self.run(move |conn| {
            let existing = fetch_device_sync(conn, &node_id)?
                .ok_or_else(|| StoreError::NotFound("device not found".into()))?;
            if existing.revoked_at.is_some() {
                return Err(StoreError::Forbidden("device is revoked".into()));
            }
            let explicit_name = match name {
                Some(raw) => {
                    let trimmed = raw.trim();
                    if trimmed.is_empty() {
                        return Err(StoreError::InvalidInput("device name is empty".into()));
                    }
                    if trimmed.chars().count() > 64 {
                        return Err(StoreError::InvalidInput(
                            "device name exceeds 64 characters".into(),
                        ));
                    }
                    if trimmed.chars().any(char::is_control) {
                        return Err(StoreError::InvalidInput(
                            "device name contains control characters".into(),
                        ));
                    }
                    Some(trimmed.to_owned())
                }
                None => None,
            };
            let next_caps = capabilities.unwrap_or(existing.capabilities);
            let caps_json =
                serde_json::to_string(&next_caps).unwrap_or_else(|_| "{}".into());
            if let Some(next_name) = explicit_name {
                conn.execute(
                    "UPDATE devices SET name = ?2, name_customized = 1, capabilities_json = ?3 WHERE node_id = ?1",
                    params![node_id, next_name, caps_json],
                )
                .map_err(map_sqlite_err)?;
            } else {
                conn.execute(
                    "UPDATE devices SET capabilities_json = ?2 WHERE node_id = ?1",
                    params![node_id, caps_json],
                )
                .map_err(map_sqlite_err)?;
            }
            fetch_device_sync(conn, &node_id)?
                .ok_or_else(|| StoreError::NotFound("device not found".into()))
        })
        .await
    }

    async fn revoke_device(
        &self,
        node_id: &str,
        actor_node_id: Option<&str>,
    ) -> Result<DateTime<Utc>, StoreError> {
        let node_id = node_id.to_owned();
        let actor = actor_node_id.map(str::to_owned);
        self.run(move |conn| {
            let tx = conn.transaction().map_err(map_sqlite_err)?;
            let now = Utc::now();
            let now_str = now.to_rfc3339();
            let updated = tx
                .execute(
                    "UPDATE devices SET revoked_at = COALESCE(revoked_at, ?2), mesh_ip = NULL WHERE node_id = ?1",
                    params![node_id, now_str],
                )
                .map_err(map_sqlite_err)?;
            if updated == 0 {
                return Err(StoreError::NotFound("device not found".into()));
            }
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
                "UPDATE control_sessions
                 SET status = 'revoked', closed_at = COALESCE(closed_at, ?2)
                 WHERE (host_node_id = ?1 OR controller_node_id = ?1) AND status = 'active'",
                params![node_id, now_str],
            )
            .map_err(map_sqlite_err)?;
            tx.execute(
                "UPDATE peer_grants SET revoked_at = COALESCE(revoked_at, ?2)
                 WHERE owner_node_id = ?1 OR peer_node_id = ?1",
                params![node_id, now_str],
            )
            .map_err(map_sqlite_err)?;
            tx.execute(
                "INSERT INTO audit_logs (actor_node_id, action, target, detail_json, created_at)
                 VALUES (?1, 'device.revoke', ?2, '{}', ?3)",
                params![actor, node_id, now_str],
            )
            .map_err(map_sqlite_err)?;
            tx.commit().map_err(map_sqlite_err)?;
            Ok(now)
        })
        .await
    }

    async fn set_device_mesh_ip(
        &self,
        node_id: &str,
        raw_mesh_ip: &str,
        swap: bool,
        owner_account_id: Option<&str>,
    ) -> Result<(DeviceRecord, Option<DeviceRecord>), StoreError> {
        let target_ip = normalize_mesh_ipv4(raw_mesh_ip)?;
        let node_id = node_id.trim().to_owned();
        let owner_filter = owner_account_id.map(str::to_owned);
        self.run(move |conn| {
            let tx = conn.transaction().map_err(map_sqlite_err)?;
            let target = tx
                .query_row(
                    "SELECT node_id, account_id, name, legacy_device_id, os, arch, app_version,
                            capabilities_json, revoked_at, created_at, last_seen_at, machine_id, mesh_ip,
                            mesh_domain
                     FROM devices WHERE node_id = ?1",
                    params![node_id],
                    read_device_row,
                )
                .optional()
                .map_err(map_sqlite_err)?
                .ok_or_else(|| StoreError::NotFound("device not found".into()))?;

            if target.revoked_at.is_some() {
                return Err(StoreError::InvalidInput("已吊销设备无法修改组网 IP，请先恢复设备".into()));
            }
            if let Some(ref owner) = owner_filter {
                if &target.account_id != owner {
                    return Err(StoreError::Forbidden(
                        "无权修改其他账号设备的组网 IP".into(),
                    ));
                }
            }

            if target.mesh_ip.as_deref() == Some(target_ip.as_str()) {
                tx.commit().map_err(map_sqlite_err)?;
                return Ok((target, None));
            }

            // Release any revoked holder that might still occupy this IP in older databases.
            tx.execute(
                "UPDATE devices SET mesh_ip = NULL WHERE mesh_ip = ?1 AND revoked_at IS NOT NULL",
                params![target_ip],
            )
            .map_err(map_sqlite_err)?;

            let occupant = tx
                .query_row(
                    "SELECT node_id, account_id, name, legacy_device_id, os, arch, app_version,
                            capabilities_json, revoked_at, created_at, last_seen_at, machine_id, mesh_ip,
                            mesh_domain
                     FROM devices WHERE mesh_ip = ?1 AND node_id != ?2 AND revoked_at IS NULL",
                    params![target_ip, node_id],
                    read_device_row,
                )
                .optional()
                .map_err(map_sqlite_err)?;

            let mut swapped_node_id: Option<String> = None;
            if let Some(occ) = occupant {
                if let Some(ref owner) = owner_filter {
                    if &occ.account_id != owner {
                        return Err(StoreError::Conflict(format!(
                            "IP {} 已被占用，请更换其他号码",
                            target_ip
                        )));
                    }
                }
                if !swap {
                    return Err(StoreError::Conflict(format!(
                        "IP {} 已被设备「{}」占用，请开启互换或更换其他号码",
                        target_ip, occ.name
                    )));
                }
                let old_ip = target.mesh_ip.clone();
                // Clear both first to satisfy UNIQUE index cleanly during swap.
                tx.execute(
                    "UPDATE devices SET mesh_ip = NULL WHERE node_id IN (?1, ?2)",
                    params![node_id, occ.node_id],
                )
                .map_err(map_sqlite_err)?;
                tx.execute(
                    "UPDATE devices SET mesh_ip = ?2 WHERE node_id = ?1",
                    params![node_id, target_ip],
                )
                .map_err(map_sqlite_err)?;
                let occ_next_ip = match old_ip {
                    Some(ip) => ip,
                    None => allocate_next_mesh_ip_sync(&tx)?,
                };
                tx.execute(
                    "UPDATE devices SET mesh_ip = ?2 WHERE node_id = ?1",
                    params![occ.node_id, occ_next_ip],
                )
                .map_err(map_sqlite_err)?;
                swapped_node_id = Some(occ.node_id);
            } else {
                tx.execute(
                    "UPDATE devices SET mesh_ip = ?2 WHERE node_id = ?1",
                    params![node_id, target_ip],
                )
                .map_err(map_sqlite_err)?;
            }

            let updated = tx
                .query_row(
                    "SELECT node_id, account_id, name, legacy_device_id, os, arch, app_version,
                            capabilities_json, revoked_at, created_at, last_seen_at, machine_id, mesh_ip,
                            mesh_domain
                     FROM devices WHERE node_id = ?1",
                    params![node_id],
                    read_device_row,
                )
                .map_err(map_sqlite_err)?;
            let swapped_dev = if let Some(ref sid) = swapped_node_id {
                tx.query_row(
                    "SELECT node_id, account_id, name, legacy_device_id, os, arch, app_version,
                            capabilities_json, revoked_at, created_at, last_seen_at, machine_id, mesh_ip,
                            mesh_domain
                     FROM devices WHERE node_id = ?1",
                    params![sid],
                    read_device_row,
                )
                .optional()
                .map_err(map_sqlite_err)?
            } else {
                None
            };
            tx.commit().map_err(map_sqlite_err)?;
            Ok((updated, swapped_dev))
        })
        .await
    }

    async fn compact_mesh_ips(
        &self,
        account_id: Option<&str>,
    ) -> Result<Vec<astmora_mesh::proto::CompactMeshIpChange>, StoreError> {
        let acct_filter = account_id.map(str::to_owned);
        self.run(move |conn| {
            let tx = conn.transaction().map_err(map_sqlite_err)?;
            // Reclaim any revoked devices' IPs first.
            tx.execute(
                "UPDATE devices SET mesh_ip = NULL WHERE revoked_at IS NOT NULL AND mesh_ip IS NOT NULL",
                [],
            )
            .map_err(map_sqlite_err)?;

            // Collect IPs reserved by OTHER accounts if scoped to one account.
            let mut reserved = std::collections::HashSet::<(u8, u8)>::new();
            if let Some(ref acct) = acct_filter {
                let mut rstmt = tx
                    .prepare(
                        "SELECT mesh_ip FROM devices
                         WHERE revoked_at IS NULL AND account_id != ?1 AND mesh_ip IS NOT NULL",
                    )
                    .map_err(map_sqlite_err)?;
                let rows = rstmt
                    .query_map(params![acct], |r| r.get::<_, String>(0))
                    .map_err(map_sqlite_err)?;
                for row in rows {
                    if let Some(pair) = parse_mesh_ipv4_pair(&row.map_err(map_sqlite_err)?) {
                        reserved.insert(pair);
                    }
                }
            }

            // Load target active devices.
            let mut targets: Vec<(String, String, Option<String>, String)> = Vec::new();
            if let Some(ref acct) = acct_filter {
                let mut stmt = tx
                    .prepare(
                        "SELECT node_id, name, mesh_ip, created_at FROM devices
                         WHERE revoked_at IS NULL AND account_id = ?1",
                    )
                    .map_err(map_sqlite_err)?;
                let rows = stmt
                    .query_map(params![acct], |r| {
                        Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
                    })
                    .map_err(map_sqlite_err)?;
                for r in rows {
                    targets.push(r.map_err(map_sqlite_err)?);
                }
            } else {
                let mut stmt = tx
                    .prepare(
                        "SELECT node_id, name, mesh_ip, created_at FROM devices
                         WHERE revoked_at IS NULL",
                    )
                    .map_err(map_sqlite_err)?;
                let rows = stmt
                    .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))
                    .map_err(map_sqlite_err)?;
                for r in rows {
                    targets.push(r.map_err(map_sqlite_err)?);
                }
            }

            // Preserve relative IP order (existing lowest IP first, then created_at, then node_id).
            targets.sort_by(|a, b| {
                let ka = a
                    .2
                    .as_deref()
                    .and_then(parse_mesh_ipv4_pair)
                    .unwrap_or((u8::MAX, u8::MAX));
                let kb = b
                    .2
                    .as_deref()
                    .and_then(parse_mesh_ipv4_pair)
                    .unwrap_or((u8::MAX, u8::MAX));
                ka.cmp(&kb).then_with(|| a.3.cmp(&b.3)).then_with(|| a.0.cmp(&b.0))
            });

            // Compute next consecutive IPs skipping only `reserved`.
            let mut next_hosts = mesh_ipv4_pool_iter().filter(|pair| !reserved.contains(pair));

            let mut plan: Vec<(String, String, Option<String>, String)> = Vec::with_capacity(targets.len());
            for (nid, name, old_ip, _created) in targets {
                let (hi, lo) = next_hosts.next().ok_or_else(|| {
                    StoreError::Conflict("virtual mesh IPv4 pool (10.123.0.0/16) is exhausted".into())
                })?;
                let new_ip = format!("10.123.{hi}.{lo}");
                plan.push((nid, name, old_ip, new_ip));
            }

            // Clear all target IPs first so UNIQUE index never conflicts during renumbering.
            for (nid, _, _, _) in &plan {
                tx.execute("UPDATE devices SET mesh_ip = NULL WHERE node_id = ?1", params![nid])
                    .map_err(map_sqlite_err)?;
            }

            let mut changes = Vec::new();
            for (nid, name, old_ip, new_ip) in plan {
                tx.execute(
                    "UPDATE devices SET mesh_ip = ?2 WHERE node_id = ?1",
                    params![nid, new_ip],
                )
                .map_err(map_sqlite_err)?;
                if old_ip.as_deref() != Some(new_ip.as_str()) {
                    changes.push(astmora_mesh::proto::CompactMeshIpChange {
                        node_id: nid,
                        name,
                        old_ip,
                        new_ip,
                    });
                }
            }

            tx.commit().map_err(map_sqlite_err)?;
            Ok(changes)
        })
        .await
    }

    async fn set_device_mesh_domain(
        &self,
        node_id: &str,
        raw_domain: Option<&str>,
        owner_account_id: Option<&str>,
        allow_reserved: bool,
    ) -> Result<DeviceRecord, StoreError> {
        let normalized = match raw_domain.map(str::trim).filter(|s| !s.is_empty()) {
            Some(raw) => Some(
                astmora_mesh::proto::validate_domain_slug(raw, allow_reserved)
                    .map_err(StoreError::InvalidInput)?,
            ),
            None => None,
        };
        let node_id = node_id.trim().to_owned();
        let owner_filter = owner_account_id.map(str::to_owned);
        self.run(move |conn| {
            let tx = conn.transaction().map_err(map_sqlite_err)?;
            let target = tx
                .query_row(
                    "SELECT node_id, account_id, name, legacy_device_id, os, arch, app_version,
                            capabilities_json, revoked_at, created_at, last_seen_at, machine_id, mesh_ip,
                            mesh_domain
                     FROM devices WHERE node_id = ?1",
                    params![node_id],
                    read_device_row,
                )
                .optional()
                .map_err(map_sqlite_err)?
                .ok_or_else(|| StoreError::NotFound("device not found".into()))?;

            if target.revoked_at.is_some() {
                return Err(StoreError::InvalidInput(
                    "已吊销设备无法修改私网域名，请先恢复设备".into(),
                ));
            }
            if let Some(ref owner) = owner_filter {
                if &target.account_id != owner {
                    return Err(StoreError::Forbidden(
                        "无权修改其他账号设备的私网域名".into(),
                    ));
                }
            }
            if target.mesh_domain == normalized {
                tx.commit().map_err(map_sqlite_err)?;
                return Ok(target);
            }
            if let Some(ref slug) = normalized {
                // Release any revoked device holding the same slug.
                tx.execute(
                    "UPDATE devices SET mesh_domain = NULL WHERE mesh_domain = ?1 AND revoked_at IS NOT NULL",
                    params![slug],
                )
                .map_err(map_sqlite_err)?;
                let conflict: Option<String> = tx
                    .query_row(
                        "SELECT name FROM devices WHERE mesh_domain = ?1 AND node_id != ?2 AND revoked_at IS NULL",
                        params![slug, node_id],
                        |r| r.get(0),
                    )
                    .optional()
                    .map_err(map_sqlite_err)?;
                if let Some(holder_name) = conflict {
                    return Err(StoreError::Conflict(format!(
                        "私网域名 '{slug}' 已被设备「{holder_name}」占用，请换一个名称"
                    )));
                }
            }
            tx.execute(
                "UPDATE devices SET mesh_domain = ?2 WHERE node_id = ?1",
                params![node_id, normalized],
            )
            .map_err(map_sqlite_err)?;
            let updated = tx
                .query_row(
                    "SELECT node_id, account_id, name, legacy_device_id, os, arch, app_version,
                            capabilities_json, revoked_at, created_at, last_seen_at, machine_id, mesh_ip,
                            mesh_domain
                     FROM devices WHERE node_id = ?1",
                    params![node_id],
                    read_device_row,
                )
                .map_err(map_sqlite_err)?;
            tx.commit().map_err(map_sqlite_err)?;
            Ok(updated)
        })
        .await
    }

    async fn get_hubnet_config(
        &self,
        fallback: &astmora_mesh::proto::HubNetConfig,
    ) -> Result<astmora_mesh::proto::HubNetConfig, StoreError> {
        let fb = fallback.clone();
        self.run(move |conn| {
            let raw: Option<String> = conn
                .query_row(
                    "SELECT value_json FROM hub_settings WHERE key = 'hubnet_config'",
                    [],
                    |r| r.get(0),
                )
                .optional()
                .map_err(map_sqlite_err)?;
            match raw {
                Some(s) => serde_json::from_str(&s).or(Ok(fb)),
                None => Ok(fb),
            }
        })
        .await
    }

    async fn save_hubnet_config(
        &self,
        cfg: &astmora_mesh::proto::HubNetConfig,
        now: DateTime<Utc>,
    ) -> Result<astmora_mesh::proto::HubNetConfig, StoreError> {
        let suffix = astmora_mesh::proto::validate_hubnet_domain_suffix(&cfg.domain_suffix)
            .map_err(StoreError::InvalidInput)?;
        let saved = astmora_mesh::proto::HubNetConfig {
            enabled: cfg.enabled,
            domain_suffix: suffix,
            allow_self_claim_domain: cfg.allow_self_claim_domain,
        };
        let raw = serde_json::to_string(&saved)
            .map_err(|e| StoreError::Storage(format!("serialize hubnet config: {e}")))?;
        let now_str = now.to_rfc3339();
        self.run(move |conn| {
            conn.execute(
                "INSERT INTO hub_settings (key, value_json, updated_at)
                 VALUES ('hubnet_config', ?1, ?2)
                 ON CONFLICT(key) DO UPDATE SET
                    value_json = excluded.value_json,
                    updated_at = excluded.updated_at",
                params![raw, now_str],
            )
            .map_err(map_sqlite_err)?;
            Ok(saved)
        })
        .await
    }

    async fn resolve_hubnet_device(
        &self,
        domain: Option<&str>,
        mesh_ip: Option<&str>,
        node_id: Option<&str>,
        now: DateTime<Utc>,
    ) -> Result<Option<NodeWithStatus>, StoreError> {
        let domain = domain
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|s| !s.is_empty());
        let mesh_ip = mesh_ip.map(|s| s.trim().to_owned()).filter(|s| !s.is_empty());
        let node_id = node_id
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|s| !s.is_empty());
        let now_str = now.to_rfc3339();
        self.run(move |conn| {
            let (where_clause, param_val) = if let Some(d) = domain {
                ("d.mesh_domain = ?1", d)
            } else if let Some(ip) = mesh_ip {
                ("d.mesh_ip = ?1", ip)
            } else if let Some(nid) = node_id {
                ("d.node_id = ?1", nid)
            } else {
                return Ok(None);
            };
            let sql = format!(
                "SELECT d.node_id, d.account_id, d.name, d.legacy_device_id, d.os, d.arch,
                        d.app_version, d.capabilities_json, d.revoked_at, d.created_at,
                        d.last_seen_at, d.machine_id, d.mesh_ip,
                        CASE WHEN e.expires_at IS NOT NULL AND e.expires_at > ?2 THEN 1 ELSE 0 END AS is_online,
                        e.direct_addrs_json, e.relay_url, d.mesh_domain
                 FROM devices d
                 LEFT JOIN accounts a ON a.id = d.account_id
                 LEFT JOIN device_endpoints e ON e.node_id = d.node_id
                 WHERE {where_clause}
                   AND d.revoked_at IS NULL
                   AND COALESCE(a.disabled_at, '') = ''
                 LIMIT 1"
            );
            conn.query_row(&sql, params![param_val, now_str], |r| {
                let dev = read_device_row(r)?;
                let online = r.get::<_, i64>(13)? != 0;
                let direct_addrs = parse_endpoint_addrs_json(r.get(14)?, online);
                let relay_url = parse_endpoint_relay_url(r.get(15)?, online);
                Ok(NodeWithStatus {
                    device: dev,
                    online,
                    direct_addrs,
                    relay_url,
                })
            })
            .optional()
            .map_err(map_sqlite_err)
        })
        .await
    }

    async fn submit_hub_market_app(
        &self,
        owner_account_id: &str,
        host_node_id: &str,
        req: &astmora_mesh::proto::SubmitHubMarketAppRequest,
        hubnet_suffix: &str,
        now: DateTime<Utc>,
    ) -> Result<astmora_mesh::proto::HubMarketAppView, StoreError> {
        let plugin_id = req.plugin_id.trim().to_owned();
        if plugin_id.is_empty() || plugin_id.len() > 64 {
            return Err(StoreError::InvalidInput("无效的应用 ID".into()));
        }
        let subdomain = req.subdomain.trim().to_ascii_lowercase();
        if subdomain.is_empty()
            || subdomain.len() > 32
            || subdomain.starts_with('-')
            || subdomain.ends_with('-')
            || !subdomain
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        {
            return Err(StoreError::InvalidInput(
                "应用子域名须为 1~32 位小写字母、数字或连字符".into(),
            ));
        }
        let name = req.name.trim().to_owned();
        if name.is_empty() || name.chars().count() > 64 {
            return Err(StoreError::InvalidInput("应用名称不能为空且不超过 64 字".into()));
        }
        let description: String = req.description.trim().chars().take(400).collect();
        let category = if req.category.trim().is_empty() {
            "general".to_owned()
        } else {
            req.category.trim().chars().take(32).collect()
        };
        let icon = if req.icon.trim().is_empty() {
            "globe".to_owned()
        } else {
            req.icon.trim().chars().take(48).collect()
        };
        let tags: Vec<String> = req
            .tags
            .iter()
            .map(|t| t.trim().chars().take(24).collect::<String>())
            .filter(|t| !t.is_empty())
            .take(8)
            .collect();
        let tags_json = serde_json::to_string(&tags).unwrap_or_else(|_| "[]".to_owned());
        let access_mode = match req.access_mode.trim().to_ascii_lowercase().as_str() {
            "passcode" => "passcode".to_owned(),
            "allowlist" => "allowlist".to_owned(),
            _ => "open".to_owned(),
        };
        let default_role = match req.default_role.trim().to_ascii_lowercase().as_str() {
            "viewer" => "viewer".to_owned(),
            _ => "member".to_owned(),
        };
        let review_account = req
            .review_account
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| s.chars().take(300).collect::<String>());
        let review_instructions = req
            .review_instructions
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| s.chars().take(1200).collect::<String>());
        let port = if req.port == 0 { 80 } else { req.port };
        let owner_id = owner_account_id.to_owned();
        let node_id = host_node_id.to_owned();
        let suffix = hubnet_suffix.to_owned();
        let now_str = now.to_rfc3339();

        self.run(move |conn| {
            let existing: Option<(String, String, String, String, String, String)> = conn
                .query_row(
                    "SELECT id, subdomain, name, description, category, review_status
                     FROM hub_market_apps
                     WHERE host_node_id = ?1 AND plugin_id = ?2",
                    params![node_id, plugin_id],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?)),
                )
                .optional()
                .map_err(map_sqlite_err)?;

            let app_id = if let Some((id, prev_sub, prev_name, prev_desc, prev_cat, prev_status)) = existing {
                if prev_status == "suspended" {
                    return Err(StoreError::Forbidden(
                        "该应用已被 Hub 管理员封禁下架，请联系管理员处理".into(),
                    ));
                }
                let content_changed = prev_sub != subdomain
                    || prev_name != name
                    || prev_desc != description
                    || prev_cat != category;
                let (next_status, clear_note) = if prev_status == "approved" && !content_changed {
                    ("approved", false)
                } else {
                    ("pending", true)
                };
                if clear_note {
                    conn.execute(
                        "UPDATE hub_market_apps
                         SET subdomain = ?2, port = ?3, name = ?4, description = ?5,
                             category = ?6, icon = ?7, tags_json = ?8, access_mode = ?9,
                             default_role = ?10, review_account = ?11, review_instructions = ?12,
                             review_status = ?13, review_note = NULL,
                             updated_at = ?14
                         WHERE id = ?1",
                        params![
                            id, subdomain, port as i64, name, description, category, icon,
                            tags_json, access_mode, default_role, review_account,
                            review_instructions, next_status, now_str
                        ],
                    )
                    .map_err(map_sqlite_err)?;
                } else {
                    conn.execute(
                        "UPDATE hub_market_apps
                         SET port = ?2, icon = ?3, tags_json = ?4, access_mode = ?5,
                             default_role = ?6, review_account = ?7, review_instructions = ?8,
                             updated_at = ?9
                         WHERE id = ?1",
                        params![
                            id, port as i64, icon, tags_json, access_mode, default_role,
                            review_account, review_instructions, now_str
                        ],
                    )
                    .map_err(map_sqlite_err)?;
                }
                id
            } else {
                let id = format!("hma_{}", Uuid::new_v4().simple());
                conn.execute(
                    "INSERT INTO hub_market_apps
                     (id, owner_account_id, host_node_id, plugin_id, subdomain, port, name,
                      description, category, icon, tags_json, access_mode, default_role,
                      review_account, review_instructions,
                      review_status, created_at, updated_at)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, 'pending', ?16, ?16)",
                    params![
                        id, owner_id, node_id, plugin_id, subdomain, port as i64, name,
                        description, category, icon, tags_json, access_mode, default_role,
                        review_account, review_instructions, now_str
                    ],
                )
                .map_err(map_sqlite_err)?;
                id
            };

            query_hub_market_app_by_id(conn, &app_id, &suffix, &now_str)?
                .ok_or_else(|| StoreError::NotFound("市场应用记录不存在".into()))
        })
        .await
    }

    async fn list_hub_market_apps(
        &self,
        viewer_account_id: Option<&str>,
        include_all_statuses: bool,
        status_filter: Option<&str>,
        hubnet_suffix: &str,
        now: DateTime<Utc>,
    ) -> Result<Vec<astmora_mesh::proto::HubMarketAppView>, StoreError> {
        let viewer = viewer_account_id.map(ToOwned::to_owned);
        let filter = status_filter
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|s| !s.is_empty() && s != "all");
        let suffix = hubnet_suffix.to_owned();
        let now_str = now.to_rfc3339();
        self.run(move |conn| {
            let mut sql = String::from(
                "SELECT m.id, m.plugin_id, m.owner_account_id, COALESCE(a.handle, ''),
                        a.display_name, a.avatar_url,
                        m.host_node_id, COALESCE(d.name, m.host_node_id), d.mesh_domain, d.mesh_ip,
                        CASE WHEN e.expires_at IS NOT NULL AND e.expires_at > ?1 THEN 1 ELSE 0 END AS is_online,
                        COALESCE(d.capabilities_json, '{}'),
                        m.subdomain, m.port, m.name, m.description, m.category, m.icon, m.tags_json,
                        m.access_mode, m.default_role, m.review_status, m.review_note, m.reviewed_at,
                        m.created_at, m.updated_at, m.review_account, m.review_instructions
                 FROM hub_market_apps m
                 LEFT JOIN devices d ON d.node_id = m.host_node_id
                 LEFT JOIN accounts a ON a.id = m.owner_account_id
                 LEFT JOIN device_endpoints e ON e.node_id = m.host_node_id
                 WHERE COALESCE(d.revoked_at, '') = '' AND COALESCE(a.disabled_at, '') = ''",
            );
            let mut rows_out = Vec::new();
            if include_all_statuses {
                if let Some(st) = filter {
                    sql.push_str(" AND m.review_status = ?2 ORDER BY CASE m.review_status WHEN 'pending' THEN 0 WHEN 'approved' THEN 1 ELSE 2 END, m.updated_at DESC");
                    let mut stmt = conn.prepare(&sql).map_err(map_sqlite_err)?;
                    let mapped = stmt
                        .query_map(params![now_str, st], |r| read_hub_market_app_row(r, &suffix))
                        .map_err(map_sqlite_err)?;
                    for item in mapped {
                        rows_out.push(item.map_err(map_sqlite_err)?);
                    }
                } else {
                    sql.push_str(" ORDER BY CASE m.review_status WHEN 'pending' THEN 0 WHEN 'approved' THEN 1 ELSE 2 END, m.updated_at DESC");
                    let mut stmt = conn.prepare(&sql).map_err(map_sqlite_err)?;
                    let mapped = stmt
                        .query_map(params![now_str], |r| read_hub_market_app_row(r, &suffix))
                        .map_err(map_sqlite_err)?;
                    for item in mapped {
                        rows_out.push(item.map_err(map_sqlite_err)?);
                    }
                }
            } else if let Some(ref viewer_id) = viewer {
                sql.push_str(" AND (m.review_status = 'approved' OR m.owner_account_id = ?2) ORDER BY CASE WHEN m.review_status = 'approved' THEN 0 ELSE 1 END, is_online DESC, m.updated_at DESC");
                let mut stmt = conn.prepare(&sql).map_err(map_sqlite_err)?;
                let mapped = stmt
                    .query_map(params![now_str, viewer_id], |r| read_hub_market_app_row(r, &suffix))
                    .map_err(map_sqlite_err)?;
                for item in mapped {
                    rows_out.push(item.map_err(map_sqlite_err)?);
                }
            } else {
                sql.push_str(" AND m.review_status = 'approved' ORDER BY is_online DESC, m.updated_at DESC");
                let mut stmt = conn.prepare(&sql).map_err(map_sqlite_err)?;
                let mapped = stmt
                    .query_map(params![now_str], |r| read_hub_market_app_row(r, &suffix))
                    .map_err(map_sqlite_err)?;
                for item in mapped {
                    rows_out.push(item.map_err(map_sqlite_err)?);
                }
            }
            // Strictly redact admin-only review credentials for non-admin, non-owner viewers.
            if !include_all_statuses {
                for item in &mut rows_out {
                    let is_owner = viewer.as_deref() == Some(item.owner_account_id.as_str());
                    if !is_owner {
                        item.review_account = None;
                        item.review_instructions = None;
                    }
                }
            }
            Ok(rows_out)
        })
        .await
    }

    async fn review_hub_market_app(
        &self,
        app_id: &str,
        status: &str,
        review_note: Option<&str>,
        hubnet_suffix: &str,
        now: DateTime<Utc>,
    ) -> Result<astmora_mesh::proto::HubMarketAppView, StoreError> {
        let norm_status = match status.trim().to_ascii_lowercase().as_str() {
            "approved" => "approved".to_owned(),
            "rejected" => "rejected".to_owned(),
            "suspended" => "suspended".to_owned(),
            "pending" => "pending".to_owned(),
            other => {
                return Err(StoreError::InvalidInput(format!(
                    "无效的审核状态 `{other}`（支持 approved / rejected / suspended / pending）"
                )));
            }
        };
        let note = review_note
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| s.chars().take(300).collect::<String>());
        let id = app_id.trim().to_owned();
        let suffix = hubnet_suffix.to_owned();
        let now_str = now.to_rfc3339();
        self.run(move |conn| {
            let affected = conn
                .execute(
                    "UPDATE hub_market_apps
                     SET review_status = ?2, review_note = ?3, reviewed_at = ?4, updated_at = ?4
                     WHERE id = ?1",
                    params![id, norm_status, note, now_str],
                )
                .map_err(map_sqlite_err)?;
            if affected == 0 {
                return Err(StoreError::NotFound(format!("未找到应用上架记录 `{id}`")));
            }
            query_hub_market_app_by_id(conn, &id, &suffix, &now_str)?
                .ok_or_else(|| StoreError::NotFound(format!("未找到应用上架记录 `{id}`")))
        })
        .await
    }

    async fn delete_hub_market_app(
        &self,
        app_id: &str,
        owner_account_id: Option<&str>,
    ) -> Result<(), StoreError> {
        let id = app_id.trim().to_owned();
        let owner = owner_account_id.map(ToOwned::to_owned);
        self.run(move |conn| {
            let affected = if let Some(acct) = owner {
                conn.execute(
                    "DELETE FROM hub_market_apps WHERE id = ?1 AND owner_account_id = ?2",
                    params![id, acct],
                )
                .map_err(map_sqlite_err)?
            } else {
                conn.execute("DELETE FROM hub_market_apps WHERE id = ?1", params![id])
                    .map_err(map_sqlite_err)?
            };
            if affected == 0 {
                return Err(StoreError::NotFound("未找到对应的市场应用记录或无权撤回".into()));
            }
            Ok(())
        })
        .await
    }

    async fn submit_hub_store_package(
        &self,
        input: SubmitHubStorePackageInput,
        now: DateTime<Utc>,
    ) -> Result<(astmora_mesh::proto::HubStorePackageView, Option<String>), StoreError> {
        let now_str = now.to_rfc3339();
        let tags_json = serde_json::to_string(&input.tags).unwrap_or_else(|_| "[]".to_owned());
        let perms_json =
            serde_json::to_string(&input.permissions).unwrap_or_else(|_| "{}".to_owned());
        self.run(move |conn| {
            // Enforce per-app_id ownership across accounts to prevent package hijacking.
            let existing_owner: Option<String> = conn
                .query_row(
                    "SELECT owner_account_id FROM hub_store_packages WHERE app_id = ?1 LIMIT 1",
                    params![input.app_id],
                    |r| r.get(0),
                )
                .optional()
                .map_err(map_sqlite_err)?;
            if let Some(owner) = existing_owner {
                if owner != input.owner_account_id {
                    return Err(StoreError::Forbidden(format!(
                        "应用 ID `{}` 已被其他开发者认领，无法覆盖发布",
                        input.app_id
                    )));
                }
            }

            let existing_ver: Option<(String, String, String)> = conn
                .query_row(
                    "SELECT id, review_status, file_rel_path
                     FROM hub_store_packages
                     WHERE app_id = ?1 AND version = ?2",
                    params![input.app_id, input.version],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                )
                .optional()
                .map_err(map_sqlite_err)?;

            let (pkg_id, replaced_file) = if let Some((id, status, old_path)) = existing_ver {
                if status == "approved" {
                    return Err(StoreError::Conflict(format!(
                        "应用 `{}` v{} 已审核上架不可覆盖，请升级 APP.yaml 中的 version 后再上传",
                        input.app_id, input.version
                    )));
                }
                if status == "suspended" {
                    return Err(StoreError::Forbidden(format!(
                        "应用 `{}` v{} 已被管理员封禁下架，请联系管理员处理",
                        input.app_id, input.version
                    )));
                }
                conn.execute(
                    "UPDATE hub_store_packages
                     SET host_node_id = ?2, name = ?3, description = ?4, category = ?5,
                         icon = ?6, tags_json = ?7, runtime_kind = ?8, has_native_ui = ?9,
                         permissions_json = ?10, min_core_version = ?11, package_sha256 = ?12,
                         package_size_bytes = ?13, file_rel_path = ?14, changelog = ?15,
                         review_status = 'pending', review_note = NULL, reviewed_at = NULL,
                         updated_at = ?16
                     WHERE id = ?1",
                    params![
                        id,
                        input.host_node_id,
                        input.name,
                        input.description,
                        input.category,
                        input.icon,
                        tags_json,
                        input.runtime_kind,
                        if input.has_native_ui { 1i64 } else { 0i64 },
                        perms_json,
                        input.min_core_version,
                        input.package_sha256,
                        input.package_size_bytes,
                        input.file_rel_path,
                        input.changelog,
                        now_str,
                    ],
                )
                .map_err(map_sqlite_err)?;
                (id, Some(old_path))
            } else {
                let id = format!("hsp_{}", Uuid::new_v4().simple());
                conn.execute(
                    "INSERT INTO hub_store_packages
                     (id, app_id, version, owner_account_id, host_node_id, name, description,
                      category, icon, tags_json, runtime_kind, has_native_ui, permissions_json,
                      min_core_version, package_sha256, package_size_bytes, file_rel_path,
                      changelog, review_status, created_at, updated_at)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15,
                             ?16, ?17, ?18, 'pending', ?19, ?19)",
                    params![
                        id,
                        input.app_id,
                        input.version,
                        input.owner_account_id,
                        input.host_node_id,
                        input.name,
                        input.description,
                        input.category,
                        input.icon,
                        tags_json,
                        input.runtime_kind,
                        if input.has_native_ui { 1i64 } else { 0i64 },
                        perms_json,
                        input.min_core_version,
                        input.package_sha256,
                        input.package_size_bytes,
                        input.file_rel_path,
                        input.changelog,
                        now_str,
                    ],
                )
                .map_err(map_sqlite_err)?;
                (id, None)
            };

            let (view, _) = query_hub_store_package_by_id(conn, &pkg_id)?
                .ok_or_else(|| StoreError::NotFound("本地应用包记录不存在".into()))?;
            Ok((view, replaced_file))
        })
        .await
    }

    async fn list_hub_store_packages(
        &self,
        viewer_account_id: Option<&str>,
        include_all_statuses: bool,
        status_filter: Option<&str>,
    ) -> Result<Vec<astmora_mesh::proto::HubStorePackageView>, StoreError> {
        let viewer = viewer_account_id.map(ToOwned::to_owned);
        let filter = status_filter
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|s| !s.is_empty() && s != "all");
        self.run(move |conn| {
            let mut sql = String::from(
                "SELECT p.id, p.app_id, p.version, p.owner_account_id, COALESCE(a.handle, ''),
                        a.display_name, p.host_node_id, p.name, p.description, p.category,
                        p.icon, p.tags_json, p.runtime_kind, p.has_native_ui, p.permissions_json,
                        p.min_core_version, p.package_sha256, p.package_size_bytes, p.changelog,
                        p.review_status, p.review_note, p.reviewed_at, p.created_at, p.updated_at,
                        p.file_rel_path
                 FROM hub_store_packages p
                 LEFT JOIN accounts a ON a.id = p.owner_account_id
                 WHERE COALESCE(a.disabled_at, '') = ''",
            );
            let mut out = Vec::new();
            if include_all_statuses {
                if let Some(st) = filter {
                    sql.push_str(" AND p.review_status = ?1 ORDER BY CASE p.review_status WHEN 'pending' THEN 0 WHEN 'approved' THEN 1 ELSE 2 END, p.updated_at DESC");
                    let mut stmt = conn.prepare(&sql).map_err(map_sqlite_err)?;
                    let mapped = stmt
                        .query_map(params![st], |r| Ok(read_hub_store_package_row(r)?.0))
                        .map_err(map_sqlite_err)?;
                    for item in mapped {
                        out.push(item.map_err(map_sqlite_err)?);
                    }
                } else {
                    sql.push_str(" ORDER BY CASE p.review_status WHEN 'pending' THEN 0 WHEN 'approved' THEN 1 ELSE 2 END, p.updated_at DESC");
                    let mut stmt = conn.prepare(&sql).map_err(map_sqlite_err)?;
                    let mapped = stmt
                        .query_map([], |r| Ok(read_hub_store_package_row(r)?.0))
                        .map_err(map_sqlite_err)?;
                    for item in mapped {
                        out.push(item.map_err(map_sqlite_err)?);
                    }
                }
            } else if let Some(viewer_id) = viewer {
                sql.push_str(" AND (p.review_status = 'approved' OR p.owner_account_id = ?1) ORDER BY CASE WHEN p.review_status = 'approved' THEN 0 ELSE 1 END, p.updated_at DESC");
                let mut stmt = conn.prepare(&sql).map_err(map_sqlite_err)?;
                let mapped = stmt
                    .query_map(params![viewer_id], |r| Ok(read_hub_store_package_row(r)?.0))
                    .map_err(map_sqlite_err)?;
                for item in mapped {
                    out.push(item.map_err(map_sqlite_err)?);
                }
            } else {
                sql.push_str(" AND p.review_status = 'approved' ORDER BY p.updated_at DESC");
                let mut stmt = conn.prepare(&sql).map_err(map_sqlite_err)?;
                let mapped = stmt
                    .query_map([], |r| Ok(read_hub_store_package_row(r)?.0))
                    .map_err(map_sqlite_err)?;
                for item in mapped {
                    out.push(item.map_err(map_sqlite_err)?);
                }
            }
            Ok(out)
        })
        .await
    }

    async fn get_hub_store_package_for_download(
        &self,
        app_id: &str,
        version: &str,
    ) -> Result<Option<(astmora_mesh::proto::HubStorePackageView, String)>, StoreError> {
        let app_id = app_id.trim().to_ascii_lowercase();
        let version = version.trim().to_owned();
        self.run(move |conn| {
            conn.query_row(
                "SELECT p.id, p.app_id, p.version, p.owner_account_id, COALESCE(a.handle, ''),
                        a.display_name, p.host_node_id, p.name, p.description, p.category,
                        p.icon, p.tags_json, p.runtime_kind, p.has_native_ui, p.permissions_json,
                        p.min_core_version, p.package_sha256, p.package_size_bytes, p.changelog,
                        p.review_status, p.review_note, p.reviewed_at, p.created_at, p.updated_at,
                        p.file_rel_path
                 FROM hub_store_packages p
                 LEFT JOIN accounts a ON a.id = p.owner_account_id
                 WHERE p.app_id = ?1 AND p.version = ?2
                 LIMIT 1",
                params![app_id, version],
                read_hub_store_package_row,
            )
            .optional()
            .map_err(map_sqlite_err)
        })
        .await
    }

    async fn get_hub_store_package_by_id(
        &self,
        id: &str,
    ) -> Result<Option<(astmora_mesh::proto::HubStorePackageView, String)>, StoreError> {
        let id = id.trim().to_owned();
        self.run(move |conn| query_hub_store_package_by_id(conn, &id))
            .await
    }

    async fn review_hub_store_package(
        &self,
        id: &str,
        status: &str,
        review_note: Option<&str>,
        now: DateTime<Utc>,
    ) -> Result<astmora_mesh::proto::HubStorePackageView, StoreError> {
        let norm_status = match status.trim().to_ascii_lowercase().as_str() {
            "approved" => "approved".to_owned(),
            "rejected" => "rejected".to_owned(),
            "suspended" => "suspended".to_owned(),
            "pending" => "pending".to_owned(),
            other => {
                return Err(StoreError::InvalidInput(format!(
                    "无效的审核状态 `{other}`（支持 approved / rejected / suspended / pending）"
                )));
            }
        };
        let note = review_note
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| s.chars().take(300).collect::<String>());
        let id = id.trim().to_owned();
        let now_str = now.to_rfc3339();
        self.run(move |conn| {
            let affected = conn
                .execute(
                    "UPDATE hub_store_packages
                     SET review_status = ?2, review_note = ?3, reviewed_at = ?4, updated_at = ?4
                     WHERE id = ?1",
                    params![id, norm_status, note, now_str],
                )
                .map_err(map_sqlite_err)?;
            if affected == 0 {
                return Err(StoreError::NotFound(format!("未找到应用包记录 `{id}`")));
            }
            let (view, _) = query_hub_store_package_by_id(conn, &id)?
                .ok_or_else(|| StoreError::NotFound(format!("未找到应用包记录 `{id}`")))?;
            Ok(view)
        })
        .await
    }

    async fn delete_hub_store_package(
        &self,
        id: &str,
        owner_account_id: Option<&str>,
    ) -> Result<String, StoreError> {
        let id = id.trim().to_owned();
        let owner = owner_account_id.map(ToOwned::to_owned);
        self.run(move |conn| {
            let rel_path: Option<String> = if let Some(ref acct) = owner {
                conn.query_row(
                    "SELECT file_rel_path FROM hub_store_packages WHERE id = ?1 AND owner_account_id = ?2",
                    params![id, acct],
                    |r| r.get(0),
                )
                .optional()
                .map_err(map_sqlite_err)?
            } else {
                conn.query_row(
                    "SELECT file_rel_path FROM hub_store_packages WHERE id = ?1",
                    params![id],
                    |r| r.get(0),
                )
                .optional()
                .map_err(map_sqlite_err)?
            };
            let Some(file_rel_path) = rel_path else {
                return Err(StoreError::NotFound("未找到对应的应用包记录或无权撤回".into()));
            };
            if let Some(acct) = owner {
                conn.execute(
                    "DELETE FROM hub_store_packages WHERE id = ?1 AND owner_account_id = ?2",
                    params![id, acct],
                )
                .map_err(map_sqlite_err)?;
            } else {
                conn.execute("DELETE FROM hub_store_packages WHERE id = ?1", params![id])
                    .map_err(map_sqlite_err)?;
            }
            Ok(file_rel_path)
        })
        .await
    }

    async fn upsert_device_endpoint(
        &self,
        node_id: &str,
        relay_url: &str,
        direct_addrs: &[SocketAddr],
        capabilities: Option<&DeviceCapabilitiesDto>,
        expires_at: DateTime<Utc>,
    ) -> Result<DeviceEndpointRecord, StoreError> {
        let node_id = node_id.to_owned();
        let relay_url = relay_url.to_owned();
        let direct_addrs = direct_addrs.to_vec();
        let capabilities = capabilities.cloned();
        self.run(move |conn| {
            let now = Utc::now();
            let now_str = now.to_rfc3339();
            let exp_str = expires_at.to_rfc3339();
            let addrs_json = serde_json::to_string(&direct_addrs).unwrap_or_else(|_| "[]".into());
            conn.execute(
                "INSERT INTO device_endpoints (node_id, relay_url, direct_addrs_json, updated_at, expires_at)
                 VALUES (?1, ?2, ?3, ?4, ?5)
                 ON CONFLICT(node_id) DO UPDATE SET
                   relay_url = excluded.relay_url,
                   direct_addrs_json = excluded.direct_addrs_json,
                   updated_at = excluded.updated_at,
                   expires_at = excluded.expires_at",
                params![node_id, relay_url, addrs_json, now_str, exp_str],
            )
            .map_err(map_sqlite_err)?;
            if let Some(caps) = capabilities {
                let caps_json = serde_json::to_string(&caps).unwrap_or_else(|_| "{}".into());
                conn.execute(
                    "UPDATE devices SET last_seen_at = ?2, capabilities_json = ?3 WHERE node_id = ?1",
                    params![node_id, now_str, caps_json],
                )
                .map_err(map_sqlite_err)?;
            } else {
                conn.execute(
                    "UPDATE devices SET last_seen_at = ?2 WHERE node_id = ?1",
                    params![node_id, now_str],
                )
                .map_err(map_sqlite_err)?;
            }
            Ok(DeviceEndpointRecord {
                node_id,
                relay_url,
                direct_addrs,
                updated_at: now,
                expires_at,
            })
        })
        .await
    }

    async fn get_device_endpoint(
        &self,
        node_id: &str,
        now: DateTime<Utc>,
    ) -> Result<Option<DeviceEndpointRecord>, StoreError> {
        let node_id = node_id.to_owned();
        self.run(move |conn| {
            let row = conn
                .query_row(
                    "SELECT node_id, relay_url, direct_addrs_json, updated_at, expires_at
                     FROM device_endpoints WHERE node_id = ?1",
                    params![node_id],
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
            match row {
                Some((node_id, relay_url, addrs_raw, updated_raw, exp_raw)) => {
                    let expires_at = parse_dt(&exp_raw)?;
                    if expires_at <= now {
                        return Ok(None);
                    }
                    let direct_addrs: Vec<SocketAddr> =
                        serde_json::from_str(&addrs_raw).unwrap_or_default();
                    Ok(Some(DeviceEndpointRecord {
                        node_id,
                        relay_url,
                        direct_addrs,
                        updated_at: parse_dt(&updated_raw)?,
                        expires_at,
                    }))
                }
                None => Ok(None),
            }
        })
        .await
    }

    async fn create_pair_invite(
        &self,
        code_hash: &str,
        issuer_node_id: &str,
        issuer_account_id: &str,
        scopes: &[String],
        mode: PairInviteMode,
        expires_at: DateTime<Utc>,
    ) -> Result<(), StoreError> {
        let code_hash = code_hash.to_owned();
        let issuer_node_id = issuer_node_id.to_owned();
        let issuer_account_id = issuer_account_id.to_owned();
        let scopes_json = serde_json::to_string(scopes).unwrap_or_else(|_| "[]".into());
        let mode_str = pair_mode_to_str(mode);
        let exp = expires_at.to_rfc3339();
        self.run(move |conn| {
            conn.execute(
                "INSERT INTO pair_invites (
                    code_hash, issuer_node_id, issuer_account_id, scopes_json, mode, expires_at,
                    redeemed_by_node_id, redeemed_at
                ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, NULL, NULL)",
                params![code_hash, issuer_node_id, issuer_account_id, scopes_json, mode_str, exp],
            )
            .map_err(map_sqlite_err)?;
            Ok(())
        })
        .await
    }

    async fn redeem_pair_invite(
        &self,
        code_hash: &str,
        redeemer_node_id: &str,
        now: DateTime<Utc>,
    ) -> Result<PeerGrantRecord, StoreError> {
        let code_hash = code_hash.to_owned();
        let redeemer_node_id = redeemer_node_id.to_owned();
        let hub_sk = self.hub_signing_key();
        self.run(move |conn| {
            let tx = conn.transaction().map_err(map_sqlite_err)?;
            let row = tx
                .query_row(
                    "SELECT issuer_node_id, issuer_account_id, scopes_json, mode, expires_at, redeemed_at
                     FROM pair_invites WHERE code_hash = ?1",
                    params![code_hash],
                    |r| {
                        Ok((
                            r.get::<_, String>(0)?,
                            r.get::<_, String>(1)?,
                            r.get::<_, String>(2)?,
                            r.get::<_, String>(3)?,
                            r.get::<_, String>(4)?,
                            r.get::<_, Option<String>>(5)?,
                        ))
                    },
                )
                .optional()
                .map_err(map_sqlite_err)?
                .ok_or_else(|| StoreError::NotFound("pairing code not found".into()))?;

            let (issuer_node_id, _invite_acc_id, scopes_json, mode_str, exp_raw, redeemed_at) = row;
            if redeemed_at.is_some() {
                return Err(StoreError::Conflict("pairing code already redeemed".into()));
            }
            if parse_dt(&exp_raw)? <= now {
                return Err(StoreError::InvalidInput("pairing code expired".into()));
            }
            if issuer_node_id == redeemer_node_id {
                return Err(StoreError::InvalidInput("cannot redeem own pairing invite".into()));
            }
            let issuer = fetch_device_sync(&tx, &issuer_node_id)?
                .ok_or_else(|| StoreError::NotFound("issuer device missing".into()))?;
            if issuer.revoked_at.is_some() {
                return Err(StoreError::Forbidden("issuer device is revoked".into()));
            }
            let redeemer = fetch_device_sync(&tx, &redeemer_node_id)?
                .ok_or_else(|| StoreError::NotFound("redeemer device missing".into()))?;
            if redeemer.revoked_at.is_some() {
                return Err(StoreError::Forbidden("redeemer device is revoked".into()));
            }

            let now_str = now.to_rfc3339();
            if pair_mode_from_str(&mode_str) == PairInviteMode::SameOwner
                && redeemer.account_id != issuer.account_id
            {
                let redeemer_auth_kind: Option<String> = tx
                    .query_row(
                        "SELECT auth_kind FROM accounts WHERE id = ?1",
                        params![redeemer.account_id],
                        |r| r.get(0),
                    )
                    .optional()
                    .map_err(map_sqlite_err)?;
                if redeemer_auth_kind.as_deref() != Some("device_key") {
                    return Err(StoreError::Forbidden(
                        "已绑定账号的设备不能通过 SameOwner 邀请码迁移，请先解绑账号".into(),
                    ));
                }
            }

            let marked = tx
                .execute(
                    "UPDATE pair_invites
                     SET redeemed_by_node_id = ?2, redeemed_at = ?3
                     WHERE code_hash = ?1 AND redeemed_at IS NULL",
                    params![code_hash, redeemer_node_id, now_str],
                )
                .map_err(map_sqlite_err)?;
            if marked == 0 {
                return Err(StoreError::Conflict("pairing code already redeemed".into()));
            }

            if pair_mode_from_str(&mode_str) == PairInviteMode::SameOwner {
                let target_account_id = issuer.account_id.clone();
                let old_account_id = redeemer.account_id.clone();
                if old_account_id != target_account_id {
                    tx.execute(
                        "UPDATE devices SET account_id = ?1 WHERE account_id = ?2",
                        params![target_account_id, old_account_id],
                    )
                    .map_err(map_sqlite_err)?;
                    tx.execute(
                        "UPDATE mesh_groups SET owner_account_id = ?1, updated_at = ?3
                         WHERE owner_account_id = ?2 AND is_account_default = 0",
                        params![target_account_id, old_account_id, now_str],
                    )
                    .map_err(map_sqlite_err)?;
                    tx.execute(
                        "UPDATE groups SET owner_account_id = ?1
                         WHERE owner_account_id = ?2 AND is_account_mesh_all = 0",
                        params![target_account_id, old_account_id],
                    )
                    .map_err(map_sqlite_err)?;
                    super::sqlite_groups::merge_account_mesh_all_group_on_account_merge_sync(
                        &tx,
                        &old_account_id,
                        &target_account_id,
                        &now_str,
                    )?;
                    tx.execute(
                        "UPDATE pair_invites SET issuer_account_id = ?1 WHERE issuer_account_id = ?2",
                        params![target_account_id, old_account_id],
                    )
                    .map_err(map_sqlite_err)?;
                }
                supersede_offline_same_machine_devices_tx(
                    &tx,
                    &target_account_id,
                    &redeemer_node_id,
                    redeemer.machine_id.as_deref(),
                    &now_str,
                )?;
                super::sqlite_mesh_groups::ensure_account_default_mesh_group_sync(
                    &tx,
                    &target_account_id,
                    Some(&redeemer_node_id),
                    &now_str,
                    hub_sk.as_ref(),
                )?;
                super::sqlite_groups::ensure_account_mesh_all_group_sync(
                    &tx,
                    &redeemer_node_id,
                    &now_str,
                )?;

                let ring_id = format!("ring_{}", &Uuid::new_v4().simple().to_string()[..12]);
                let detail = serde_json::json!({
                    "owner_account_id": target_account_id,
                    "previous_account_id": old_account_id,
                    "issuer_node_id": issuer_node_id,
                });
                tx.execute(
                    "INSERT INTO audit_logs (actor_node_id, action, target, detail_json, created_at)
                     VALUES (?1, 'peer.ring.join', ?2, ?3, ?4)",
                    params![redeemer_node_id, issuer_node_id, detail.to_string(), now_str],
                )
                .map_err(map_sqlite_err)?;
                tx.commit().map_err(map_sqlite_err)?;

                return Ok(PeerGrantRecord {
                    id: ring_id,
                    owner_node_id: issuer_node_id,
                    owner_account_id: target_account_id.clone(),
                    peer_node_id: redeemer_node_id,
                    peer_account_id: target_account_id,
                    scopes: vec![
                        SCOPE_WORKBENCH.into(),
                        SCOPE_XFER.into(),
                        SCOPE_GROUP.into(),
                    ],
                    mode: PairInviteMode::SameOwner,
                    created_at: now,
                    revoked_at: None,
                });
            }

            let grant_id = format!("pg_{}", &Uuid::new_v4().simple().to_string()[..16]);
            tx.execute(
                "INSERT INTO peer_grants (id, owner_node_id, peer_node_id, scopes_json, created_at, revoked_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, NULL)
                 ON CONFLICT(owner_node_id, peer_node_id) DO UPDATE SET
                   scopes_json = excluded.scopes_json,
                   revoked_at = NULL",
                params![grant_id, issuer_node_id, redeemer_node_id, scopes_json, now_str],
            )
            .map_err(map_sqlite_err)?;

            let stored = tx
                .query_row(
                    "SELECT id, owner_node_id, peer_node_id, scopes_json, created_at, revoked_at
                     FROM peer_grants WHERE owner_node_id = ?1 AND peer_node_id = ?2",
                    params![issuer_node_id, redeemer_node_id],
                    |r| {
                        let scopes_s: String = r.get(3)?;
                        let scopes: Vec<String> =
                            serde_json::from_str(&scopes_s).unwrap_or_default();
                        let created_s: String = r.get(4)?;
                        let revoked_s: Option<String> = r.get(5)?;
                        Ok(PeerGrantRecord {
                            id: r.get(0)?,
                            owner_node_id: r.get(1)?,
                            owner_account_id: issuer.account_id.clone(),
                            peer_node_id: r.get(2)?,
                            peer_account_id: redeemer.account_id.clone(),
                            scopes,
                            mode: PairInviteMode::PeerGrant,
                            created_at: DateTime::parse_from_rfc3339(&created_s)
                                .map(|dt| dt.with_timezone(&Utc))
                                .unwrap_or(now),
                            revoked_at: revoked_s
                                .and_then(|s| DateTime::parse_from_rfc3339(&s).ok())
                                .map(|dt| dt.with_timezone(&Utc)),
                        })
                    },
                )
                .map_err(map_sqlite_err)?;

            tx.execute(
                "INSERT INTO audit_logs (actor_node_id, action, target, detail_json, created_at)
                 VALUES (?1, 'peer.grant.redeem', ?2, ?3, ?4)",
                params![redeemer_node_id, issuer_node_id, scopes_json, now_str],
            )
            .map_err(map_sqlite_err)?;
            tx.commit().map_err(map_sqlite_err)?;
            Ok(stored)
        })
        .await
    }

    async fn list_grants_for_node(&self, node_id: &str) -> Result<Vec<PeerGrantRecord>, StoreError> {
        let node_id = node_id.to_owned();
        self.run(move |conn| {
            let mut stmt = conn
                .prepare(
                    "SELECT g.id, g.owner_node_id, o.account_id, g.peer_node_id, p.account_id,
                            g.scopes_json, g.created_at, g.revoked_at
                     FROM peer_grants g
                     JOIN devices o ON o.node_id = g.owner_node_id
                     JOIN devices p ON p.node_id = g.peer_node_id
                     WHERE (g.owner_node_id = ?1 OR g.peer_node_id = ?1)
                       AND g.revoked_at IS NULL
                       AND o.revoked_at IS NULL
                       AND p.revoked_at IS NULL
                     ORDER BY g.created_at DESC",
                )
                .map_err(map_sqlite_err)?;
            let rows = stmt
                .query_map(params![node_id], |r| {
                    let scopes_s: String = r.get(5)?;
                    let scopes: Vec<String> = serde_json::from_str(&scopes_s).unwrap_or_default();
                    let created_s: String = r.get(6)?;
                    Ok(PeerGrantRecord {
                        id: r.get(0)?,
                        owner_node_id: r.get(1)?,
                        owner_account_id: r.get(2)?,
                        peer_node_id: r.get(3)?,
                        peer_account_id: r.get(4)?,
                        scopes,
                        mode: PairInviteMode::PeerGrant,
                        created_at: DateTime::parse_from_rfc3339(&created_s)
                            .map(|dt| dt.with_timezone(&Utc))
                            .unwrap_or_else(|_| Utc::now()),
                        revoked_at: None,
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

    async fn has_active_grant(&self, node_a: &str, node_b: &str) -> Result<bool, StoreError> {
        let node_a = node_a.to_owned();
        let node_b = node_b.to_owned();
        self.run(move |conn| {
            let found: Option<i64> = conn
                .query_row(
                    "SELECT 1
                     FROM peer_grants g
                     JOIN devices o ON o.node_id = g.owner_node_id
                     JOIN devices p ON p.node_id = g.peer_node_id
                     WHERE ((g.owner_node_id = ?1 AND g.peer_node_id = ?2)
                         OR (g.owner_node_id = ?2 AND g.peer_node_id = ?1))
                       AND g.revoked_at IS NULL
                       AND o.revoked_at IS NULL
                       AND p.revoked_at IS NULL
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

    async fn revoke_grant(
        &self,
        grant_id: &str,
        actor_node_id: &str,
        actor_account_id: &str,
    ) -> Result<(), StoreError> {
        let grant_id = grant_id.to_owned();
        let actor_node_id = actor_node_id.to_owned();
        let actor_account_id = actor_account_id.to_owned();
        self.run(move |conn| {
            let row = conn
                .query_row(
                    "SELECT g.owner_node_id, o.account_id, g.peer_node_id, p.account_id
                     FROM peer_grants g
                     JOIN devices o ON o.node_id = g.owner_node_id
                     JOIN devices p ON p.node_id = g.peer_node_id
                     WHERE g.id = ?1",
                    params![grant_id],
                    |r| {
                        Ok((
                            r.get::<_, String>(0)?,
                            r.get::<_, String>(1)?,
                            r.get::<_, String>(2)?,
                            r.get::<_, String>(3)?,
                        ))
                    },
                )
                .optional()
                .map_err(map_sqlite_err)?
                .ok_or_else(|| StoreError::NotFound("grant not found".into()))?;

            let (owner_node, owner_acct, peer_node, peer_acct) = row;
            if owner_node != actor_node_id
                && peer_node != actor_node_id
                && owner_acct != actor_account_id
                && peer_acct != actor_account_id
            {
                return Err(StoreError::Forbidden(
                    "not authorized to revoke this peer grant".into(),
                ));
            }

            let now_str = Utc::now().to_rfc3339();
            conn.execute(
                "UPDATE peer_grants SET revoked_at = COALESCE(revoked_at, ?2) WHERE id = ?1",
                params![grant_id, now_str],
            )
            .map_err(map_sqlite_err)?;
            let _ = conn.execute(
                "INSERT INTO audit_logs (actor_node_id, action, target, detail_json, created_at)
                 VALUES (?1, 'peer.grant.revoke', ?2, '{}', ?3)",
                params![actor_node_id, grant_id, now_str],
            );
            Ok(())
        })
        .await
    }

    async fn write_audit_log(
        &self,
        actor_node_id: Option<&str>,
        action: &str,
        target: &str,
        detail: serde_json::Value,
    ) -> Result<(), StoreError> {
        let actor = actor_node_id.map(str::to_owned);
        let action = action.to_owned();
        let target = target.to_owned();
        let detail_json = detail.to_string();
        self.run(move |conn| {
            let now = Utc::now().to_rfc3339();
            conn.execute(
                "INSERT INTO audit_logs (actor_node_id, action, target, detail_json, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                params![actor, action, target, detail_json, now],
            )
            .map_err(map_sqlite_err)?;
            Ok(())
        })
        .await
    }

    async fn shares_active_group(&self, node_a: &str, node_b: &str) -> Result<bool, StoreError> {
        self.shares_active_group_impl(node_a, node_b).await
    }

    async fn list_group_peer_nodes(
        &self,
        node_id: &str,
        now: DateTime<Utc>,
    ) -> Result<Vec<NodeWithStatus>, StoreError> {
        self.list_group_peer_nodes_impl(node_id, now).await
    }

    async fn list_active_group_member_ids(&self, group_id: &str) -> Result<Vec<String>, StoreError> {
        self.list_active_group_member_ids_impl(group_id).await
    }

    async fn create_group(
        &self,
        owner: &DeviceRecord,
        req: &CreateGroupRequest,
    ) -> Result<GroupView, StoreError> {
        self.create_group_impl(owner, req).await
    }

    async fn list_groups(
        &self,
        requester_node_id: &str,
        public_only: bool,
    ) -> Result<Vec<GroupView>, StoreError> {
        self.list_groups_impl(requester_node_id, public_only).await
    }

    async fn get_group(&self, group_id: &str) -> Result<Option<GroupView>, StoreError> {
        self.get_group_impl(group_id).await
    }

    async fn update_group(
        &self,
        group_id: &str,
        actor_node_id: &str,
        req: &UpdateGroupRequest,
        now: DateTime<Utc>,
    ) -> Result<GroupView, StoreError> {
        self.update_group_impl(group_id, actor_node_id, req, now)
            .await
    }

    async fn set_group_default(
        &self,
        group_id: &str,
        is_default: bool,
        now: DateTime<Utc>,
    ) -> Result<GroupView, StoreError> {
        self.set_group_default_impl(group_id, is_default, now).await
    }

    async fn delete_group(
        &self,
        group_id: &str,
        actor_node_id: &str,
        now: DateTime<Utc>,
    ) -> Result<(Vec<(String, String)>, Vec<String>), StoreError> {
        self.delete_group_impl(group_id, actor_node_id, now).await
    }

    async fn get_group_member(
        &self,
        group_id: &str,
        node_id: &str,
        now: DateTime<Utc>,
    ) -> Result<Option<GroupMemberView>, StoreError> {
        self.get_group_member_impl(group_id, node_id, now).await
    }

    async fn list_group_members(
        &self,
        group_id: &str,
        now: DateTime<Utc>,
    ) -> Result<Vec<GroupMemberView>, StoreError> {
        self.list_group_members_impl(group_id, now).await
    }

    async fn update_group_member(
        &self,
        group_id: &str,
        target_node_id: &str,
        actor_node_id: &str,
        body: &UpdateGroupMemberBody,
        now: DateTime<Utc>,
    ) -> Result<GroupMemberView, StoreError> {
        self.update_group_member_impl(group_id, target_node_id, actor_node_id, body, now)
            .await
    }

    async fn remove_group_member(
        &self,
        group_id: &str,
        target_node_id: &str,
        actor_node_id: &str,
    ) -> Result<(), StoreError> {
        self.remove_group_member_impl(group_id, target_node_id, actor_node_id)
            .await
    }

    async fn list_group_agents(
        &self,
        group_id: &str,
        now: DateTime<Utc>,
    ) -> Result<Vec<astmora_mesh::proto::GroupAgentView>, StoreError> {
        self.list_group_agents_impl(group_id, now).await
    }

    async fn add_group_agent(
        &self,
        group_id: &str,
        host: &DeviceRecord,
        req: &astmora_mesh::proto::AddGroupAgentRequest,
        now: DateTime<Utc>,
    ) -> Result<astmora_mesh::proto::GroupAgentView, StoreError> {
        self.add_group_agent_impl(group_id, host, req, now).await
    }

    async fn update_group_agent(
        &self,
        group_id: &str,
        target_node_id: &str,
        agent_id: &str,
        actor_node_id: &str,
        req: &astmora_mesh::proto::UpdateGroupAgentRequest,
        now: DateTime<Utc>,
    ) -> Result<astmora_mesh::proto::GroupAgentView, StoreError> {
        self.update_group_agent_impl(group_id, target_node_id, agent_id, actor_node_id, req, now)
            .await
    }

    async fn remove_group_agent(
        &self,
        group_id: &str,
        target_node_id: &str,
        agent_id: &str,
        actor_node_id: &str,
        now: DateTime<Utc>,
    ) -> Result<(), StoreError> {
        self.remove_group_agent_impl(group_id, target_node_id, agent_id, actor_node_id, now)
            .await
    }

    async fn insert_group_file(
        &self,
        group_id: &str,
        uploader: &DeviceRecord,
        file_id: &str,
        file_name: &str,
        mime_type: &str,
        size_bytes: u64,
        sha256: &str,
        meta: &serde_json::Value,
        storage_backend: &str,
        storage_key: &str,
        message_seq: Option<i64>,
        now: DateTime<Utc>,
    ) -> Result<astmora_mesh::proto::GroupFileView, StoreError> {
        self.insert_group_file_impl(
            group_id,
            uploader,
            file_id,
            file_name,
            mime_type,
            size_bytes,
            sha256,
            meta,
            storage_backend,
            storage_key,
            message_seq,
            now,
        )
        .await
    }

    async fn list_group_files(
        &self,
        group_id: &str,
        limit: u32,
    ) -> Result<Vec<astmora_mesh::proto::GroupFileView>, StoreError> {
        self.list_group_files_impl(group_id, limit).await
    }

    async fn get_group_file(
        &self,
        group_id: &str,
        file_id: &str,
    ) -> Result<Option<(astmora_mesh::proto::GroupFileView, String)>, StoreError> {
        self.get_group_file_impl(group_id, file_id).await
    }

    async fn delete_group_file(
        &self,
        group_id: &str,
        file_id: &str,
        actor_node_id: &str,
        now: DateTime<Utc>,
    ) -> Result<(astmora_mesh::proto::GroupFileView, String), StoreError> {
        self.delete_group_file_impl(group_id, file_id, actor_node_id, now)
            .await
    }

    async fn create_join_request(
        &self,
        group_id: &str,
        requester: &DeviceRecord,
        message: &str,
    ) -> Result<JoinRequestView, StoreError> {
        self.create_join_request_impl(group_id, requester, message)
            .await
    }

    async fn list_join_requests(&self, group_id: &str) -> Result<Vec<JoinRequestView>, StoreError> {
        self.list_join_requests_impl(group_id).await
    }

    async fn review_join_request(
        &self,
        group_id: &str,
        request_id: &str,
        reviewer_node_id: &str,
        body: &ReviewJoinRequestBody,
    ) -> Result<JoinRequestView, StoreError> {
        self.review_join_request_impl(group_id, request_id, reviewer_node_id, body)
            .await
    }

    async fn append_group_event(
        &self,
        group_id: &str,
        sender: &DeviceRecord,
        req: &PostGroupEventRequest,
    ) -> Result<GroupEventView, StoreError> {
        self.append_group_event_impl(group_id, sender, req).await
    }

    async fn pull_group_catchup(
        &self,
        group_id: &str,
        requester_node_id: &str,
        after_seq: i64,
        before_seq: Option<i64>,
        limit: u32,
        now: DateTime<Utc>,
    ) -> Result<GroupCatchupResponse, StoreError> {
        self.pull_group_catchup_impl(
            group_id,
            requester_node_id,
            after_seq,
            before_seq,
            limit,
            now,
        )
        .await
    }

    async fn write_group_summary(
        &self,
        group_id: &str,
        author: &DeviceRecord,
        req: &PostGroupSummaryRequest,
    ) -> Result<GroupSummaryView, StoreError> {
        self.write_group_summary_impl(group_id, author, req).await
    }

    async fn reclaim_expired_tasks(
        &self,
        group_id: &str,
        now: DateTime<Utc>,
    ) -> Result<Vec<GroupTaskView>, StoreError> {
        self.reclaim_expired_tasks_impl(group_id, now).await
    }

    async fn list_group_tasks(
        &self,
        group_id: &str,
        now: DateTime<Utc>,
    ) -> Result<Vec<GroupTaskView>, StoreError> {
        self.list_group_tasks_impl(group_id, now).await
    }

    async fn create_group_task(
        &self,
        group_id: &str,
        creator: &DeviceRecord,
        req: &CreateGroupTaskRequest,
    ) -> Result<(GroupTaskView, GroupEventView), StoreError> {
        self.create_group_task_impl(group_id, creator, req).await
    }

    async fn claim_group_task(
        &self,
        group_id: &str,
        task_id: &str,
        claimer: &DeviceRecord,
        lease_secs: Option<i64>,
    ) -> Result<(GroupTaskView, GroupEventView), StoreError> {
        self.claim_group_task_impl(group_id, task_id, claimer, lease_secs)
            .await
    }

    async fn submit_group_task(
        &self,
        group_id: &str,
        task_id: &str,
        submitter: &DeviceRecord,
        req: &SubmitGroupTaskResultRequest,
    ) -> Result<(GroupTaskView, GroupEventView), StoreError> {
        self.submit_group_task_impl(group_id, task_id, submitter, req)
            .await
    }

    async fn review_group_task(
        &self,
        group_id: &str,
        task_id: &str,
        reviewer: &DeviceRecord,
        req: &ReviewGroupTaskRequest,
    ) -> Result<(GroupTaskView, GroupEventView), StoreError> {
        self.review_group_task_impl(group_id, task_id, reviewer, req)
            .await
    }

    // ------------------------------------------------------------------------
    // Device Mesh Groups & Optional Account Binding
    // ------------------------------------------------------------------------

    async fn unbind_device_from_account(
        &self,
        node_id: &str,
    ) -> Result<(DeviceRecord, Vec<String>), StoreError> {
        self.unbind_device_from_account_impl(node_id).await
    }

    async fn shares_active_mesh_group(&self, node_a: &str, node_b: &str) -> Result<bool, StoreError> {
        self.shares_active_mesh_group_impl(node_a, node_b).await
    }

    async fn list_mesh_group_peer_nodes(
        &self,
        node_id: &str,
        now: DateTime<Utc>,
    ) -> Result<Vec<(NodeWithStatus, Vec<String>)>, StoreError> {
        self.list_mesh_group_peer_nodes_impl(node_id, now).await
    }

    async fn create_mesh_group(
        &self,
        owner: &DeviceRecord,
        req: &CreateMeshGroupRequest,
    ) -> Result<MeshGroupView, StoreError> {
        self.create_mesh_group_impl(owner, req).await
    }

    async fn list_mesh_groups_for_node(
        &self,
        requester: &DeviceRecord,
        now: DateTime<Utc>,
    ) -> Result<Vec<MeshGroupView>, StoreError> {
        self.list_mesh_groups_for_node_impl(requester, now).await
    }

    async fn get_mesh_group(
        &self,
        group_id: &str,
        requester: &DeviceRecord,
        now: DateTime<Utc>,
    ) -> Result<Option<MeshGroupView>, StoreError> {
        self.get_mesh_group_impl(group_id, requester, now).await
    }

    async fn update_mesh_group(
        &self,
        group_id: &str,
        actor: &DeviceRecord,
        req: &UpdateMeshGroupRequest,
        now: DateTime<Utc>,
    ) -> Result<(MeshGroupView, Vec<String>), StoreError> {
        self.update_mesh_group_impl(group_id, actor, req, now).await
    }

    async fn delete_mesh_group(
        &self,
        group_id: &str,
        actor: &DeviceRecord,
        now: DateTime<Utc>,
    ) -> Result<Vec<String>, StoreError> {
        self.delete_mesh_group_impl(group_id, actor, now).await
    }

    async fn create_mesh_group_invite(
        &self,
        group_id: &str,
        actor: &DeviceRecord,
        req: &CreateMeshGroupInviteRequest,
        now: DateTime<Utc>,
    ) -> Result<MeshGroupInviteView, StoreError> {
        self.create_mesh_group_invite_impl(group_id, actor, req, now)
            .await
    }

    async fn revoke_mesh_group_invite(
        &self,
        group_id: &str,
        invite_id: &str,
        actor: &DeviceRecord,
        now: DateTime<Utc>,
    ) -> Result<(), StoreError> {
        self.revoke_mesh_group_invite_impl(group_id, invite_id, actor, now)
            .await
    }

    async fn join_mesh_group_by_code(
        &self,
        code: &str,
        joiner: &DeviceRecord,
        now: DateTime<Utc>,
    ) -> Result<(MeshGroupView, Vec<String>), StoreError> {
        self.join_mesh_group_by_code_impl(code, joiner, now).await
    }

    async fn update_mesh_group_member(
        &self,
        group_id: &str,
        target_node_id: &str,
        actor: &DeviceRecord,
        new_role: MeshGroupRole,
        now: DateTime<Utc>,
    ) -> Result<(MeshGroupMemberView, Vec<String>), StoreError> {
        self.update_mesh_group_member_impl(group_id, target_node_id, actor, new_role, now)
            .await
    }

    async fn remove_mesh_group_member(
        &self,
        group_id: &str,
        target_node_id: &str,
        actor: &DeviceRecord,
        now: DateTime<Utc>,
    ) -> Result<Vec<String>, StoreError> {
        self.remove_mesh_group_member_impl(group_id, target_node_id, actor, now)
            .await
    }

    async fn admin_list_mesh_groups(
        &self,
        now: DateTime<Utc>,
    ) -> Result<Vec<MeshGroupView>, StoreError> {
        self.admin_list_mesh_groups_impl(now).await
    }

    async fn admin_create_mesh_group(
        &self,
        req: &AdminCreateMeshGroupRequest,
        now: DateTime<Utc>,
    ) -> Result<MeshGroupView, StoreError> {
        self.admin_create_mesh_group_impl(req, now).await
    }

    async fn ensure_bootstrap_mesh_group(
        &self,
        name: &str,
        fixed_code: &str,
        now: DateTime<Utc>,
    ) -> Result<MeshGroupView, StoreError> {
        self.ensure_bootstrap_mesh_group_impl(name, fixed_code, now)
            .await
    }

    async fn admin_add_mesh_group_member(
        &self,
        group_id: &str,
        node_id: &str,
        role: MeshGroupRole,
        now: DateTime<Utc>,
    ) -> Result<(MeshGroupView, Vec<String>), StoreError> {
        self.admin_add_mesh_group_member_impl(group_id, node_id, role, now)
            .await
    }

    async fn admin_remove_mesh_group_member(
        &self,
        group_id: &str,
        node_id: &str,
        now: DateTime<Utc>,
    ) -> Result<Vec<String>, StoreError> {
        self.admin_remove_mesh_group_member_impl(group_id, node_id, now)
            .await
    }

    async fn admin_delete_mesh_group(
        &self,
        group_id: &str,
        now: DateTime<Utc>,
    ) -> Result<Vec<String>, StoreError> {
        self.admin_delete_mesh_group_impl(group_id, now).await
    }

    // ------------------------------------------------------------------------
    // Standalone Remote Control Invites & Sessions
    // ------------------------------------------------------------------------

    async fn get_control_invites(
        &self,
        host_node_id: &str,
    ) -> Result<ControlInvitesResponse, StoreError> {
        self.get_control_invites_impl(host_node_id).await
    }

    async fn refresh_control_invite(
        &self,
        host_node_id: &str,
        kind: ControlInviteKind,
        now: DateTime<Utc>,
    ) -> Result<RefreshControlInviteStoreResult, StoreError> {
        self.refresh_control_invite_impl(host_node_id, kind, now)
            .await
    }

    async fn set_control_invite_enabled(
        &self,
        host_node_id: &str,
        kind: ControlInviteKind,
        enabled: bool,
        now: DateTime<Utc>,
    ) -> Result<RefreshControlInviteStoreResult, StoreError> {
        self.set_control_invite_enabled_impl(host_node_id, kind, enabled, now)
            .await
    }

    async fn redeem_control_invite(
        &self,
        code: &str,
        controller: &DeviceRecord,
        now: DateTime<Utc>,
    ) -> Result<RedeemControlInviteStoreResult, StoreError> {
        self.redeem_control_invite_impl(code, controller, now).await
    }

    async fn list_control_sessions_for_host(
        &self,
        host_node_id: &str,
    ) -> Result<Vec<ControlSessionView>, StoreError> {
        self.list_control_sessions_for_host_impl(host_node_id).await
    }

    async fn revoke_control_session(
        &self,
        session_id: &str,
        actor_node_id: &str,
        now: DateTime<Utc>,
    ) -> Result<(String, String), StoreError> {
        self.revoke_control_session_impl(session_id, actor_node_id, now)
            .await
    }

    async fn ensure_web_gateway_device(
        &self,
        gateway_node_id: &str,
        now: DateTime<Utc>,
    ) -> Result<DeviceRecord, StoreError> {
        let node_id = gateway_node_id.trim().to_owned();
        let now_str = now.to_rfc3339();
        self.run(move |conn| {
            let tx = conn.transaction().map_err(map_sqlite_err)?;
            let sys_acc_id = "sys_web_remote_gateway";
            tx.execute(
                "INSERT OR IGNORE INTO accounts
                    (id, handle, password_hash, auth_kind, display_name, created_at)
                 VALUES (?1, '__web_remote_gateway__', '!disabled', 'system', 'Web 远控网关', ?2)",
                params![sys_acc_id, now_str],
            )
            .map_err(map_sqlite_err)?;
            tx.execute(
                "INSERT INTO devices
                    (node_id, account_id, name, os, arch, app_version, capabilities_json,
                     revoked_at, created_at, last_seen_at)
                 VALUES (?1, ?2, 'Web 浏览器网关', 'web', 'browser', 'hub-gateway', '{}', NULL, ?3, ?3)
                 ON CONFLICT(node_id) DO UPDATE SET
                    revoked_at = NULL,
                    last_seen_at = excluded.last_seen_at",
                params![node_id, sys_acc_id, now_str],
            )
            .map_err(map_sqlite_err)?;
            let dev = tx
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
            Ok(dev)
        })
        .await
    }

    async fn upsert_relay_node(
        &self,
        owner: &DeviceRecord,
        req: &PublishRelayRequest,
        ttl_secs: i64,
        now: DateTime<Utc>,
    ) -> Result<(RelayEndpointView, Vec<String>), StoreError> {
        self.upsert_relay_node_impl(owner, req, ttl_secs, now).await
    }

    async fn delete_relay_node(
        &self,
        owner: &DeviceRecord,
        now: DateTime<Utc>,
    ) -> Result<Vec<String>, StoreError> {
        self.delete_relay_node_impl(owner, now).await
    }

    async fn list_visible_relays_for_node(
        &self,
        requester: &DeviceRecord,
        now: DateTime<Utc>,
    ) -> Result<Vec<RelayEndpointView>, StoreError> {
        self.list_visible_relays_for_node_impl(requester, now).await
    }

    async fn list_global_relays(
        &self,
        now: DateTime<Utc>,
    ) -> Result<Vec<RelayEndpointView>, StoreError> {
        self.list_global_relays_impl(now).await
    }

    async fn admin_overview_stats(
        &self,
        now: DateTime<Utc>,
    ) -> Result<AdminOverviewStats, StoreError> {
        self.admin_overview_stats_impl(now).await
    }

    async fn admin_list_accounts(
        &self,
        now: DateTime<Utc>,
    ) -> Result<Vec<AdminAccountView>, StoreError> {
        self.admin_list_accounts_impl(now).await
    }

    async fn admin_set_account_disabled(
        &self,
        account_id: &str,
        disabled: bool,
        now: DateTime<Utc>,
    ) -> Result<(AdminAccountView, Vec<String>), StoreError> {
        self.admin_set_account_disabled_impl(account_id, disabled, now)
            .await
    }

    async fn admin_list_devices(
        &self,
        now: DateTime<Utc>,
    ) -> Result<Vec<AdminDeviceView>, StoreError> {
        self.admin_list_devices_impl(now).await
    }

    async fn admin_revoke_device(
        &self,
        node_id: &str,
        now: DateTime<Utc>,
    ) -> Result<(Vec<String>, bool), StoreError> {
        self.admin_revoke_device_impl(node_id, now).await
    }

    async fn admin_restore_device(&self, node_id: &str) -> Result<(), StoreError> {
        self.admin_restore_device_impl(node_id).await
    }

    async fn admin_delete_device(
        &self,
        node_id: &str,
    ) -> Result<(Vec<(String, Vec<String>)>, Vec<String>), StoreError> {
        self.admin_delete_device_impl(node_id).await
    }

    async fn admin_list_relays(
        &self,
        now: DateTime<Utc>,
    ) -> Result<Vec<AdminRelayView>, StoreError> {
        self.admin_list_relays_impl(now).await
    }

    async fn admin_evict_relay(&self, node_id: &str) -> Result<Vec<String>, StoreError> {
        self.admin_evict_relay_impl(node_id).await
    }

    async fn admin_rotate_mesh_group_invite(
        &self,
        group_id: &str,
        now: DateTime<Utc>,
    ) -> Result<(MeshGroupInviteView, Vec<String>), StoreError> {
        self.admin_rotate_mesh_group_invite_impl(group_id, now).await
    }

    async fn admin_list_control_sessions(
        &self,
        now: DateTime<Utc>,
    ) -> Result<Vec<AdminControlSessionView>, StoreError> {
        self.admin_list_control_sessions_impl(now).await
    }

    async fn admin_revoke_control_session(
        &self,
        session_id: &str,
        now: DateTime<Utc>,
    ) -> Result<(String, String), StoreError> {
        self.admin_revoke_control_session_impl(session_id, now).await
    }

    async fn admin_list_audit_logs(
        &self,
        limit: usize,
    ) -> Result<Vec<AdminAuditLogView>, StoreError> {
        self.admin_list_audit_logs_impl(limit).await
    }

    async fn list_domain_routes_for_owner(
        &self,
        owner_account_id: &str,
        base_domain: &str,
        now: DateTime<Utc>,
    ) -> Result<Vec<astmora_mesh::proto::DomainRouteView>, StoreError> {
        self.list_domain_routes_for_owner_impl(owner_account_id, base_domain, now)
            .await
    }

    async fn admin_list_domain_routes(
        &self,
        base_domain: &str,
        now: DateTime<Utc>,
    ) -> Result<Vec<astmora_mesh::proto::DomainRouteView>, StoreError> {
        self.admin_list_domain_routes_impl(base_domain, now).await
    }

    async fn create_domain_route(
        &self,
        actor_account_id: Option<&str>,
        is_admin: bool,
        req: &astmora_mesh::proto::CreateDomainRouteRequest,
        base_domain: &str,
        now: DateTime<Utc>,
    ) -> Result<astmora_mesh::proto::DomainRouteView, StoreError> {
        self.create_domain_route_impl(actor_account_id, is_admin, req, base_domain, now)
            .await
    }

    async fn update_domain_route(
        &self,
        route_id: &str,
        actor_account_id: Option<&str>,
        is_admin: bool,
        req: &astmora_mesh::proto::UpdateDomainRouteRequest,
        base_domain: &str,
        now: DateTime<Utc>,
    ) -> Result<astmora_mesh::proto::DomainRouteView, StoreError> {
        self.update_domain_route_impl(route_id, actor_account_id, is_admin, req, base_domain, now)
            .await
    }

    async fn delete_domain_route(
        &self,
        route_id: &str,
        actor_account_id: Option<&str>,
        is_admin: bool,
    ) -> Result<(), StoreError> {
        self.delete_domain_route_impl(route_id, actor_account_id, is_admin)
            .await
    }

    async fn resolve_domain_route_by_slug(
        &self,
        slug: &str,
        requester_node_id: Option<&str>,
        bypass_peer_check: bool,
        base_domain: &str,
        now: DateTime<Utc>,
    ) -> Result<Option<astmora_mesh::proto::DomainRouteView>, StoreError> {
        self.resolve_domain_route_by_slug_impl(
            slug,
            requester_node_id,
            bypass_peer_check,
            base_domain,
            now,
        )
        .await
    }

    async fn get_billing_config(
        &self,
        fallback: &astmora_mesh::proto::BillingPublicInfo,
    ) -> Result<astmora_mesh::proto::BillingPublicInfo, StoreError> {
        self.get_billing_config_impl(fallback).await
    }

    async fn update_billing_config(
        &self,
        fallback: &astmora_mesh::proto::BillingPublicInfo,
        req: &astmora_mesh::proto::AdminUpdateBillingConfigRequest,
        now: DateTime<Utc>,
    ) -> Result<astmora_mesh::proto::BillingPublicInfo, StoreError> {
        self.update_billing_config_impl(fallback, req, now).await
    }

    async fn list_billing_plans(
        &self,
        include_private: bool,
    ) -> Result<Vec<astmora_mesh::proto::BillingPlanDto>, StoreError> {
        self.list_billing_plans_impl(include_private).await
    }

    async fn get_billing_plan(
        &self,
        plan_id: &str,
    ) -> Result<Option<astmora_mesh::proto::BillingPlanDto>, StoreError> {
        self.get_billing_plan_impl(plan_id).await
    }

    async fn upsert_billing_plan(
        &self,
        plan_id: &str,
        req: &astmora_mesh::proto::AdminUpsertPlanRequest,
        now: DateTime<Utc>,
    ) -> Result<astmora_mesh::proto::BillingPlanDto, StoreError> {
        self.upsert_billing_plan_impl(plan_id, req, now).await
    }

    async fn get_account_subscription(
        &self,
        account_id: &str,
        default_plan_id: &str,
        now: DateTime<Utc>,
    ) -> Result<astmora_mesh::proto::AccountSubscriptionDto, StoreError> {
        self.get_account_subscription_impl(account_id, default_plan_id, now)
            .await
    }

    async fn set_account_subscription(
        &self,
        account_id: &str,
        req: &astmora_mesh::proto::AdminSetAccountSubscriptionRequest,
        now: DateTime<Utc>,
    ) -> Result<astmora_mesh::proto::AccountSubscriptionDto, StoreError> {
        self.set_account_subscription_impl(account_id, req, now)
            .await
    }

    async fn get_account_usage_summary(
        &self,
        account_id: &str,
        now: DateTime<Utc>,
    ) -> Result<astmora_mesh::proto::AccountUsageSummaryDto, StoreError> {
        self.get_account_usage_summary_impl(account_id, now).await
    }

    async fn adjust_account_credits(
        &self,
        account_id: &str,
        req: &astmora_mesh::proto::AdminAdjustCreditsRequest,
        now: DateTime<Utc>,
    ) -> Result<astmora_mesh::proto::CreditLedgerEntryDto, StoreError> {
        self.adjust_account_credits_impl(account_id, req, now).await
    }

    async fn list_account_credit_ledger(
        &self,
        account_id: &str,
        limit: usize,
    ) -> Result<Vec<astmora_mesh::proto::CreditLedgerEntryDto>, StoreError> {
        self.list_account_credit_ledger_impl(account_id, limit)
            .await
    }

    async fn list_account_node_ids(&self, account_id: &str) -> Result<Vec<String>, StoreError> {
        self.list_account_node_ids_impl(account_id).await
    }

    async fn list_online_node_ids(&self, now: DateTime<Utc>) -> Result<Vec<String>, StoreError> {
        self.list_online_node_ids_impl(now).await
    }

    async fn health_check(&self) -> Result<(), StoreError> {
        self.run(|conn| {
            let one: i64 = conn
                .query_row("SELECT 1", [], |r| r.get(0))
                .map_err(map_sqlite_err)?;
            if one == 1 {
                Ok(())
            } else {
                Err(StoreError::Storage("sqlite health check failed".into()))
            }
        })
        .await
    }

    async fn wal_checkpoint_passive(&self) -> Result<(), StoreError> {
        self.run(|conn| {
            conn.execute_batch("PRAGMA wal_checkpoint(PASSIVE);")
                .map_err(map_sqlite_err)?;
            Ok(())
        })
        .await
    }

    async fn backup_to(&self, dest: &Path) -> Result<(), StoreError> {
        let dest_buf = dest.to_path_buf();
        self.run(move |conn| {
            if let Some(parent) = dest_buf.parent() {
                if !parent.as_os_str().is_empty() {
                    std::fs::create_dir_all(parent)
                        .map_err(|e| StoreError::Storage(format!("create backup dir failed: {e}")))?;
                }
            }
            if dest_buf.exists() {
                let _ = std::fs::remove_file(&dest_buf);
            }
            let escaped = dest_buf.to_string_lossy().replace('\'', "''");
            conn.execute_batch(&format!("VACUUM INTO '{escaped}';"))
                .map_err(map_sqlite_err)?;
            Ok(())
        })
        .await
    }

    async fn install_enterprise_license(
        &self,
        signed: &astmora_mesh::proto::SignedEnterpriseLicense,
        now: DateTime<Utc>,
    ) -> Result<(), StoreError> {
        self.install_enterprise_license_impl(signed, now).await
    }

    async fn get_active_enterprise_license(
        &self,
    ) -> Result<Option<astmora_mesh::proto::SignedEnterpriseLicense>, StoreError> {
        self.get_active_enterprise_license_impl().await
    }

    async fn delete_enterprise_license(&self) -> Result<bool, StoreError> {
        self.delete_enterprise_license_impl().await
    }

    async fn update_account_password_and_revoke_sessions(
        &self,
        account_id: &str,
        new_password_hash: &str,
    ) -> Result<(), StoreError> {
        let aid = account_id.trim().to_owned();
        let hash = new_password_hash.to_owned();
        self.run(move |conn| {
            let tx = conn.transaction().map_err(map_sqlite_err)?;
            let updated = tx
                .execute(
                    "UPDATE accounts SET password_hash = ?2, auth_kind = 'password' WHERE id = ?1",
                    params![aid, hash],
                )
                .map_err(map_sqlite_err)?;
            if updated == 0 {
                return Err(StoreError::NotFound("account not found".into()));
            }
            tx.execute("DELETE FROM account_sessions WHERE account_id = ?1", params![aid])
                .map_err(map_sqlite_err)?;
            tx.commit().map_err(map_sqlite_err)?;
            Ok(())
        })
        .await
    }

    async fn export_account_data(
        &self,
        account_id: &str,
    ) -> Result<serde_json::Value, StoreError> {
        let aid = account_id.trim().to_owned();
        self.run(move |conn| {
            let profile: serde_json::Value = conn
                .query_row(
                    "SELECT id, handle, auth_kind, email, email_verified_at, display_name, avatar_url, created_at, disabled_at
                     FROM accounts WHERE id = ?1",
                    params![aid],
                    |r| {
                        Ok(serde_json::json!({
                            "id": r.get::<_, String>(0)?,
                            "handle": r.get::<_, String>(1)?,
                            "auth_kind": r.get::<_, String>(2)?,
                            "email": r.get::<_, Option<String>>(3)?,
                            "email_verified_at": r.get::<_, Option<String>>(4)?,
                            "display_name": r.get::<_, Option<String>>(5)?,
                            "avatar_url": r.get::<_, Option<String>>(6)?,
                            "created_at": r.get::<_, String>(7)?,
                            "disabled_at": r.get::<_, Option<String>>(8)?,
                        }))
                    },
                )
                .optional()
                .map_err(map_sqlite_err)?
                .ok_or_else(|| StoreError::NotFound("account not found".into()))?;

            let mut id_stmt = conn
                .prepare(
                    "SELECT provider, provider_user_id, email, display_name, created_at
                     FROM account_identities WHERE account_id = ?1",
                )
                .map_err(map_sqlite_err)?;
            let identities: Vec<serde_json::Value> = id_stmt
                .query_map(params![aid], |r| {
                    Ok(serde_json::json!({
                        "provider": r.get::<_, String>(0)?,
                        "provider_user_id": r.get::<_, String>(1)?,
                        "email": r.get::<_, Option<String>>(2)?,
                        "display_name": r.get::<_, Option<String>>(3)?,
                        "created_at": r.get::<_, String>(4)?,
                    }))
                })
                .map_err(map_sqlite_err)?
                .collect::<Result<Vec<_>, _>>()
                .map_err(map_sqlite_err)?;

            let mut dev_stmt = conn
                .prepare(
                    "SELECT node_id, name, mesh_ip, os, arch, app_version, revoked_at, created_at, last_seen_at
                     FROM devices WHERE account_id = ?1",
                )
                .map_err(map_sqlite_err)?;
            let devices: Vec<serde_json::Value> = dev_stmt
                .query_map(params![aid], |r| {
                    Ok(serde_json::json!({
                        "node_id": r.get::<_, String>(0)?,
                        "name": r.get::<_, String>(1)?,
                        "mesh_ip": r.get::<_, Option<String>>(2)?,
                        "os": r.get::<_, String>(3)?,
                        "arch": r.get::<_, String>(4)?,
                        "app_version": r.get::<_, String>(5)?,
                        "revoked_at": r.get::<_, Option<String>>(6)?,
                        "created_at": r.get::<_, String>(7)?,
                        "last_seen_at": r.get::<_, String>(8)?,
                    }))
                })
                .map_err(map_sqlite_err)?
                .collect::<Result<Vec<_>, _>>()
                .map_err(map_sqlite_err)?;

            let subscription: Option<serde_json::Value> = conn
                .query_row(
                    "SELECT plan_id, status, source, current_period_start, current_period_end, cancel_at_period_end, updated_at
                     FROM account_subscriptions WHERE account_id = ?1",
                    params![aid],
                    |r| {
                        Ok(serde_json::json!({
                            "plan_id": r.get::<_, String>(0)?,
                            "status": r.get::<_, String>(1)?,
                            "source": r.get::<_, String>(2)?,
                            "current_period_start": r.get::<_, Option<String>>(3)?,
                            "current_period_end": r.get::<_, Option<String>>(4)?,
                            "cancel_at_period_end": r.get::<_, i64>(5)? != 0,
                            "updated_at": r.get::<_, String>(6)?,
                        }))
                    },
                )
                .optional()
                .map_err(map_sqlite_err)?;

            let mut cred_stmt = conn
                .prepare(
                    "SELECT id, delta, balance_after, reason, ref_id, created_at
                     FROM billing_credit_ledger WHERE account_id = ?1
                     ORDER BY created_at DESC LIMIT 200",
                )
                .map_err(map_sqlite_err)?;
            let credit_ledger: Vec<serde_json::Value> = cred_stmt
                .query_map(params![aid], |r| {
                    Ok(serde_json::json!({
                        "id": r.get::<_, String>(0)?,
                        "delta": r.get::<_, i64>(1)?,
                        "balance_after": r.get::<_, i64>(2)?,
                        "reason": r.get::<_, String>(3)?,
                        "ref_id": r.get::<_, Option<String>>(4)?,
                        "created_at": r.get::<_, String>(5)?,
                    }))
                })
                .map_err(map_sqlite_err)?
                .collect::<Result<Vec<_>, _>>()
                .map_err(map_sqlite_err)?;

            Ok(serde_json::json!({
                "schema_version": 1,
                "exported_at": Utc::now().to_rfc3339(),
                "account": profile,
                "oauth_identities": identities,
                "devices": devices,
                "subscription": subscription,
                "credit_ledger": credit_ledger,
            }))
        })
        .await
    }

    async fn delete_account_self(&self, account_id: &str) -> Result<Vec<String>, StoreError> {
        let aid = account_id.trim().to_owned();
        self.run(move |conn| {
            let tx = conn.transaction().map_err(map_sqlite_err)?;
            let node_ids: Vec<String> = {
                let mut stmt = tx
                    .prepare("SELECT node_id FROM devices WHERE account_id = ?1")
                    .map_err(map_sqlite_err)?;
                let rows = stmt
                    .query_map(params![aid], |r| r.get::<_, String>(0))
                    .map_err(map_sqlite_err)?;
                rows.collect::<Result<Vec<_>, _>>().map_err(map_sqlite_err)?
            };
            // Clean up owned resources referencing this account or its devices before deleting account.
            let _ = tx.execute("DELETE FROM domain_routes WHERE account_id = ?1", params![aid]);
            let _ = tx.execute("DELETE FROM pair_invites WHERE issuer_account_id = ?1", params![aid]);
            let _ = tx.execute("DELETE FROM groups WHERE owner_account_id = ?1", params![aid]);
            let _ = tx.execute("DELETE FROM mesh_groups WHERE owner_account_id = ?1", params![aid]);
            for nid in &node_ids {
                let _ = tx.execute("DELETE FROM group_members WHERE node_id = ?1", params![nid]);
                let _ = tx.execute("DELETE FROM mesh_group_members WHERE node_id = ?1", params![nid]);
                let _ = tx.execute("DELETE FROM peer_grants WHERE grantor_node_id = ?1 OR grantee_node_id = ?1", params![nid]);
                let _ = tx.execute("DELETE FROM device_endpoints WHERE node_id = ?1", params![nid]);
            }
            let deleted = tx
                .execute("DELETE FROM accounts WHERE id = ?1", params![aid])
                .map_err(map_sqlite_err)?;
            if deleted == 0 {
                return Err(StoreError::NotFound("account not found".into()));
            }
            tx.commit().map_err(map_sqlite_err)?;
            Ok(node_ids)
        })
        .await
    }

    async fn get_admin_credentials(
        &self,
    ) -> Result<Option<crate::store::AdminCredentialsRecord>, StoreError> {
        self.get_admin_credentials_impl().await
    }

    async fn save_admin_credentials(
        &self,
        creds: &crate::store::AdminCredentialsRecord,
    ) -> Result<(), StoreError> {
        self.save_admin_credentials_impl(creds).await
    }

    async fn get_gateway_bridge_config(
        &self,
        fallback: &super::GatewayBridgeConfig,
    ) -> Result<super::GatewayBridgeConfig, StoreError> {
        self.get_gateway_bridge_config_impl(fallback).await
    }

    async fn save_gateway_bridge_config(
        &self,
        cfg: &super::GatewayBridgeConfig,
        now: DateTime<Utc>,
    ) -> Result<super::GatewayBridgeConfig, StoreError> {
        self.save_gateway_bridge_config_impl(cfg, now).await
    }

    async fn get_account_gateway_key(
        &self,
        account_id: &str,
    ) -> Result<Option<super::AccountGatewayKeyRecord>, StoreError> {
        self.get_account_gateway_key_impl(account_id).await
    }

    async fn upsert_account_gateway_key(
        &self,
        rec: &super::AccountGatewayKeyRecord,
    ) -> Result<(), StoreError> {
        self.upsert_account_gateway_key_impl(rec).await
    }

    async fn count_account_gateway_keys(&self) -> Result<usize, StoreError> {
        self.count_account_gateway_keys_impl().await
    }

    async fn list_provisioned_gateway_account_ids(&self) -> Result<Vec<String>, StoreError> {
        self.list_provisioned_gateway_account_ids_impl().await
    }

    async fn consume_account_credits(
        &self,
        account_id: &str,
        credits: i64,
        reason: &str,
        ref_id: &str,
        now: DateTime<Utc>,
    ) -> Result<(astmora_mesh::proto::CreditLedgerEntryDto, bool), StoreError> {
        self.consume_account_credits_impl(account_id, credits, reason, ref_id, now)
            .await
    }
}

fn read_hub_market_app_row(
    r: &rusqlite::Row<'_>,
    hubnet_suffix: &str,
) -> rusqlite::Result<astmora_mesh::proto::HubMarketAppView> {
    let host_mesh_domain: Option<String> = r.get(8)?;
    let subdomain: String = r.get(12)?;
    let port: u16 = r.get::<_, i64>(13)?.clamp(1, 65535) as u16;
    let caps_json: String = r.get(11)?;
    let caps: DeviceCapabilitiesDto = serde_json::from_str(&caps_json).unwrap_or_default();
    let host_hubnet_allow_inbound =
        astmora_mesh::proto::capabilities_hubnet_allow_inbound(&caps);
    let tags_json: String = r.get(18)?;
    let tags: Vec<String> = serde_json::from_str(&tags_json).unwrap_or_default();
    let port_suffix = if port == 80 {
        String::new()
    } else {
        format!(":{port}")
    };
    let access_url = host_mesh_domain
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|dom| format!("http://{subdomain}.{dom}.{hubnet_suffix}{port_suffix}"));
    Ok(astmora_mesh::proto::HubMarketAppView {
        id: r.get(0)?,
        plugin_id: r.get(1)?,
        owner_account_id: r.get(2)?,
        owner_handle: r.get(3)?,
        owner_display_name: r.get(4)?,
        owner_avatar_url: r.get(5)?,
        host_node_id: r.get(6)?,
        host_device_name: r.get(7)?,
        host_mesh_domain,
        host_mesh_ip: r.get(9)?,
        host_online: r.get::<_, i64>(10)? != 0,
        host_hubnet_allow_inbound,
        subdomain,
        port,
        access_url,
        name: r.get(14)?,
        description: r.get(15)?,
        category: r.get(16)?,
        icon: r.get(17)?,
        tags,
        access_mode: r.get(19)?,
        default_role: r.get(20)?,
        review_account: r.get(26)?,
        review_instructions: r.get(27)?,
        review_status: r.get(21)?,
        review_note: r.get(22)?,
        reviewed_at: r.get(23)?,
        created_at: r.get(24)?,
        updated_at: r.get(25)?,
    })
}

fn query_hub_market_app_by_id(
    conn: &Connection,
    app_id: &str,
    hubnet_suffix: &str,
    now_str: &str,
) -> Result<Option<astmora_mesh::proto::HubMarketAppView>, StoreError> {
    conn.query_row(
        "SELECT m.id, m.plugin_id, m.owner_account_id, COALESCE(a.handle, ''),
                a.display_name, a.avatar_url,
                m.host_node_id, COALESCE(d.name, m.host_node_id), d.mesh_domain, d.mesh_ip,
                CASE WHEN e.expires_at IS NOT NULL AND e.expires_at > ?2 THEN 1 ELSE 0 END AS is_online,
                COALESCE(d.capabilities_json, '{}'),
                m.subdomain, m.port, m.name, m.description, m.category, m.icon, m.tags_json,
                m.access_mode, m.default_role, m.review_status, m.review_note, m.reviewed_at,
                m.created_at, m.updated_at, m.review_account, m.review_instructions
         FROM hub_market_apps m
         LEFT JOIN devices d ON d.node_id = m.host_node_id
         LEFT JOIN accounts a ON a.id = m.owner_account_id
         LEFT JOIN device_endpoints e ON e.node_id = m.host_node_id
         WHERE m.id = ?1
         LIMIT 1",
        params![app_id, now_str],
        |r| read_hub_market_app_row(r, hubnet_suffix),
    )
    .optional()
    .map_err(map_sqlite_err)
}

fn read_hub_store_package_row(
    r: &rusqlite::Row<'_>,
) -> rusqlite::Result<(astmora_mesh::proto::HubStorePackageView, String)> {
    let tags_json: String = r.get(11)?;
    let tags: Vec<String> = serde_json::from_str(&tags_json).unwrap_or_default();
    let perms_json: String = r.get(14)?;
    let permissions: astmora_mesh::proto::HubStorePackagePermissions =
        serde_json::from_str(&perms_json).unwrap_or_default();
    let view = astmora_mesh::proto::HubStorePackageView {
        id: r.get(0)?,
        app_id: r.get(1)?,
        version: r.get(2)?,
        owner_account_id: r.get(3)?,
        owner_handle: r.get(4)?,
        owner_display_name: r.get(5)?,
        host_node_id: r.get(6)?,
        name: r.get(7)?,
        description: r.get(8)?,
        category: r.get(9)?,
        icon: r.get(10)?,
        tags,
        runtime_kind: r.get(12)?,
        has_native_ui: r.get::<_, i64>(13)? != 0,
        permissions,
        min_core_version: r.get(15)?,
        package_sha256: r.get(16)?,
        package_size_bytes: r.get(17)?,
        changelog: r.get(18)?,
        review_status: r.get(19)?,
        review_note: r.get(20)?,
        reviewed_at: r.get(21)?,
        created_at: r.get(22)?,
        updated_at: r.get(23)?,
    };
    let file_rel_path: String = r.get(24)?;
    Ok((view, file_rel_path))
}

fn query_hub_store_package_by_id(
    conn: &Connection,
    id: &str,
) -> Result<Option<(astmora_mesh::proto::HubStorePackageView, String)>, StoreError> {
    conn.query_row(
        "SELECT p.id, p.app_id, p.version, p.owner_account_id, COALESCE(a.handle, ''),
                a.display_name, p.host_node_id, p.name, p.description, p.category,
                p.icon, p.tags_json, p.runtime_kind, p.has_native_ui, p.permissions_json,
                p.min_core_version, p.package_sha256, p.package_size_bytes, p.changelog,
                p.review_status, p.review_note, p.reviewed_at, p.created_at, p.updated_at,
                p.file_rel_path
         FROM hub_store_packages p
         LEFT JOIN accounts a ON a.id = p.owner_account_id
         WHERE p.id = ?1
         LIMIT 1",
        params![id],
        read_hub_store_package_row,
    )
    .optional()
    .map_err(map_sqlite_err)
}

#[cfg(test)]
mod mesh_ip_pool_tests {
    use super::*;

    #[test]
    fn mesh_ip_pool_allocates_primary_slash24_first_then_overflows_cleanly() {
        let store = SqliteHubStore::open_in_memory().expect("in-memory hub store");
        let conn = store.conn.lock().unwrap_or_else(|e| e.into_inner());
        let now = Utc::now().to_rfc3339();
        conn.execute(
            "INSERT INTO accounts (id, handle, password_hash, auth_kind, created_at)
             VALUES ('acc_pool', 'pool', 'x', 'password', ?1)",
            params![now],
        )
        .unwrap();

        // Fill all 254 slots of 10.123.45.1..=254
        for i in 1u16..=254u16 {
            let ip = allocate_next_mesh_ip_sync(&conn).expect("allocate primary /24");
            assert_eq!(ip, format!("10.123.45.{i}"));
            conn.execute(
                "INSERT INTO devices (node_id, account_id, name, mesh_ip, last_seen_at, created_at)
                 VALUES (?1, 'acc_pool', 'd', ?2, ?3, ?3)",
                params![format!("node_{i}"), ip, now],
            )
            .unwrap();
        }

        // Device #255 must seamlessly overflow into 10.123.46.1 instead of failing!
        let overflow_ip = allocate_next_mesh_ip_sync(&conn).expect("allocate overflow /16");
        assert_eq!(overflow_ip, "10.123.46.1");
        assert!(astmora_mesh::proto::is_astmora_mesh_ip(
            overflow_ip.parse().unwrap()
        ));

        // Verify PRAGMA user_version was recorded.
        let ver: i64 = conn
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .unwrap();
        assert_eq!(ver, HUB_SCHEMA_USER_VERSION);
    }
}
