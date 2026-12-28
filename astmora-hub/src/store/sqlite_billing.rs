use astmora_mesh::proto::{
    AccountSubscriptionDto, AccountUsageSummaryDto, AdminAdjustCreditsRequest,
    AdminSetAccountSubscriptionRequest, AdminUpdateBillingConfigRequest, AdminUpsertPlanRequest,
    BillingMode, BillingPlanDto, BillingPublicInfo, CreditLedgerEntryDto, HubEdition,
    PlanLimitsDto, FEATURE_CLOUD_SPACE, FEATURE_COMPUTE_SHARE, FEATURE_DOMAIN_ROUTES,
    FEATURE_E2EE_SYNC, FEATURE_ENTERPRISE_AUDIT_EXPORT, FEATURE_ENTERPRISE_POLICY_LOCK,
    FEATURE_ENTERPRISE_RBAC, FEATURE_ENTERPRISE_SSO, FEATURE_IM_CHANNELS, FEATURE_MESH_RELAY_FAST,
    FEATURE_REMOTE_CONTROL, PLAN_ENTERPRISE, PLAN_FREE, PLAN_MAX, PLAN_PRO,
};
use chrono::{DateTime, Duration, Utc};
use rusqlite::{params, Connection, OptionalExtension};
use uuid::Uuid;

use super::{
    sqlite::{map_sqlite_err, SqliteHubStore},
    StoreError,
};

const BILLING_CONFIG_KEY: &str = "billing_config";
const GATEWAY_BRIDGE_CONFIG_KEY: &str = "gateway_bridge_config";

pub(super) const BILLING_SCHEMA_SQL: &str = r#"
CREATE TABLE IF NOT EXISTS hub_settings (
    key        TEXT PRIMARY KEY,
    value_json TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS billing_plans (
    id                  TEXT PRIMARY KEY,
    edition             TEXT NOT NULL DEFAULT 'personal_saas',
    name                TEXT NOT NULL,
    description         TEXT NOT NULL DEFAULT '',
    price_monthly_cents INTEGER NOT NULL DEFAULT 0,
    price_yearly_cents  INTEGER NOT NULL DEFAULT 0,
    currency            TEXT NOT NULL DEFAULT 'CNY',
    max_devices         INTEGER NOT NULL DEFAULT 0,
    max_groups          INTEGER NOT NULL DEFAULT 0,
    max_mesh_groups     INTEGER NOT NULL DEFAULT 0,
    max_domain_routes   INTEGER NOT NULL DEFAULT 0,
    max_file_bytes      INTEGER NOT NULL DEFAULT 26214400,
    monthly_credits     INTEGER NOT NULL DEFAULT 0,
    features_json       TEXT NOT NULL DEFAULT '[]',
    sort_order          INTEGER NOT NULL DEFAULT 0,
    is_public           INTEGER NOT NULL DEFAULT 1,
    updated_at          TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS account_subscriptions (
    account_id               TEXT PRIMARY KEY REFERENCES accounts(id) ON DELETE CASCADE,
    plan_id                  TEXT NOT NULL REFERENCES billing_plans(id),
    status                   TEXT NOT NULL DEFAULT 'active',
    source                   TEXT NOT NULL DEFAULT 'default',
    external_customer_id     TEXT,
    external_subscription_id TEXT,
    current_period_start     TEXT,
    current_period_end       TEXT,
    cancel_at_period_end     INTEGER NOT NULL DEFAULT 0,
    note                     TEXT,
    updated_at               TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS billing_credit_ledger (
    id            TEXT PRIMARY KEY,
    account_id    TEXT NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    delta         INTEGER NOT NULL,
    balance_after INTEGER NOT NULL,
    reason        TEXT NOT NULL,
    ref_id        TEXT,
    created_at    TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_billing_credit_ledger_account
    ON billing_credit_ledger(account_id, created_at DESC);
CREATE INDEX IF NOT EXISTS idx_billing_credit_ledger_ref
    ON billing_credit_ledger(account_id, ref_id) WHERE ref_id IS NOT NULL;

CREATE TABLE IF NOT EXISTS account_gateway_keys (
    account_id    TEXT PRIMARY KEY REFERENCES accounts(id) ON DELETE CASCADE,
    router_key_id INTEGER NOT NULL DEFAULT 0,
    api_key       TEXT NOT NULL,
    key_prefix    TEXT NOT NULL DEFAULT '',
    depleted      INTEGER NOT NULL DEFAULT 0,
    updated_at    TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS enterprise_licenses (
    id            TEXT PRIMARY KEY,
    org_name      TEXT NOT NULL,
    edition       TEXT NOT NULL DEFAULT 'enterprise',
    max_seats     INTEGER NOT NULL DEFAULT 0,
    max_devices   INTEGER NOT NULL DEFAULT 0,
    features_json TEXT NOT NULL DEFAULT '[]',
    issued_at     TEXT NOT NULL,
    expires_at    TEXT NOT NULL,
    signature     TEXT NOT NULL,
    raw_payload   TEXT NOT NULL,
    installed_at  TEXT NOT NULL
);
"#;

pub(super) fn seed_default_billing_plans(conn: &Connection) -> Result<(), StoreError> {
    let now_str = Utc::now().to_rfc3339();
    let defaults: Vec<BillingPlanDto> = vec![
        BillingPlanDto {
            id: PLAN_FREE.to_owned(),
            edition: HubEdition::PersonalSaas,
            name: "个人免费版".to_owned(),
            description: "单机与基础跨设备组网，支持自备 API Key（BYOK）".to_owned(),
            price_monthly_cents: 0,
            price_yearly_cents: 0,
            currency: "CNY".to_owned(),
            limits: PlanLimitsDto {
                max_devices: 2,
                max_groups: 2,
                max_mesh_groups: 2,
                max_domain_routes: 1,
                max_file_bytes: 25 * 1024 * 1024,
                monthly_credits: 0,
            },
            features: vec![],
            sort_order: 10,
            is_public: true,
            updated_at: now_str.clone(),
        },
        BillingPlanDto {
            id: PLAN_PRO.to_owned(),
            edition: HubEdition::PersonalSaas,
            name: "个人专业版".to_owned(),
            description: "多端高速互联、远控操控、IM 消息通道、E2EE 云同步与官方模型月额度"
                .to_owned(),
            price_monthly_cents: 3900,
            price_yearly_cents: 39000,
            currency: "CNY".to_owned(),
            limits: PlanLimitsDto {
                max_devices: 10,
                max_groups: 10,
                max_mesh_groups: 10,
                max_domain_routes: 5,
                max_file_bytes: 100 * 1024 * 1024,
                monthly_credits: 500_000,
            },
            features: vec![
                FEATURE_MESH_RELAY_FAST.to_owned(),
                FEATURE_REMOTE_CONTROL.to_owned(),
                FEATURE_DOMAIN_ROUTES.to_owned(),
                FEATURE_E2EE_SYNC.to_owned(),
                FEATURE_IM_CHANNELS.to_owned(),
                FEATURE_COMPUTE_SHARE.to_owned(),
            ],
            sort_order: 20,
            is_public: true,
            updated_at: now_str.clone(),
        },
        BillingPlanDto {
            id: PLAN_MAX.to_owned(),
            edition: HubEdition::PersonalSaas,
            name: "个人旗舰版".to_owned(),
            description: "全量个人云端能力、30 台设备、高额模型包与托管云空间支持".to_owned(),
            price_monthly_cents: 12900,
            price_yearly_cents: 129000,
            currency: "CNY".to_owned(),
            limits: PlanLimitsDto {
                max_devices: 30,
                max_groups: 30,
                max_mesh_groups: 30,
                max_domain_routes: 20,
                max_file_bytes: 256 * 1024 * 1024,
                monthly_credits: 2_000_000,
            },
            features: vec![
                FEATURE_MESH_RELAY_FAST.to_owned(),
                FEATURE_REMOTE_CONTROL.to_owned(),
                FEATURE_DOMAIN_ROUTES.to_owned(),
                FEATURE_E2EE_SYNC.to_owned(),
                FEATURE_IM_CHANNELS.to_owned(),
                FEATURE_COMPUTE_SHARE.to_owned(),
                FEATURE_CLOUD_SPACE.to_owned(),
            ],
            sort_order: 30,
            is_public: true,
            updated_at: now_str.clone(),
        },
        BillingPlanDto {
            id: PLAN_ENTERPRISE.to_owned(),
            edition: HubEdition::Enterprise,
            name: "企业私有化版".to_owned(),
            description: "企业内网专属部署、组织 RBAC、策略锁、SSO 与全量审计导出（按 License 授权）"
                .to_owned(),
            price_monthly_cents: 0,
            price_yearly_cents: 0,
            currency: "CNY".to_owned(),
            limits: PlanLimitsDto {
                max_devices: 0,
                max_groups: 0,
                max_mesh_groups: 0,
                max_domain_routes: 0,
                max_file_bytes: 512 * 1024 * 1024,
                monthly_credits: 0,
            },
            features: vec![
                FEATURE_MESH_RELAY_FAST.to_owned(),
                FEATURE_REMOTE_CONTROL.to_owned(),
                FEATURE_DOMAIN_ROUTES.to_owned(),
                FEATURE_E2EE_SYNC.to_owned(),
                FEATURE_IM_CHANNELS.to_owned(),
                FEATURE_COMPUTE_SHARE.to_owned(),
                FEATURE_CLOUD_SPACE.to_owned(),
                FEATURE_ENTERPRISE_RBAC.to_owned(),
                FEATURE_ENTERPRISE_POLICY_LOCK.to_owned(),
                FEATURE_ENTERPRISE_AUDIT_EXPORT.to_owned(),
                FEATURE_ENTERPRISE_SSO.to_owned(),
            ],
            sort_order: 90,
            is_public: false,
            updated_at: now_str,
        },
    ];

    for plan in defaults {
        let features_json =
            serde_json::to_string(&plan.features).unwrap_or_else(|_| "[]".to_owned());
        conn.execute(
            "INSERT OR IGNORE INTO billing_plans (
                 id, edition, name, description, price_monthly_cents, price_yearly_cents,
                 currency, max_devices, max_groups, max_mesh_groups, max_domain_routes,
                 max_file_bytes, monthly_credits, features_json, sort_order, is_public, updated_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17)",
            params![
                plan.id,
                plan.edition.as_str(),
                plan.name,
                plan.description,
                plan.price_monthly_cents,
                plan.price_yearly_cents,
                plan.currency,
                plan.limits.max_devices as i64,
                plan.limits.max_groups as i64,
                plan.limits.max_mesh_groups as i64,
                plan.limits.max_domain_routes as i64,
                plan.limits.max_file_bytes as i64,
                plan.limits.monthly_credits,
                features_json,
                plan.sort_order,
                if plan.is_public { 1i64 } else { 0i64 },
                plan.updated_at,
            ],
        )
        .map_err(map_sqlite_err)?;
    }
    Ok(())
}

fn read_plan_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<BillingPlanDto> {
    let edition_raw: String = row.get(1)?;
    let max_devices: i64 = row.get(7)?;
    let max_groups: i64 = row.get(8)?;
    let max_mesh_groups: i64 = row.get(9)?;
    let max_domain_routes: i64 = row.get(10)?;
    let max_file_bytes: i64 = row.get(11)?;
    let monthly_credits: i64 = row.get(12)?;
    let features_raw: String = row.get(13)?;
    let is_public: i64 = row.get(15)?;
    let features: Vec<String> = serde_json::from_str(&features_raw).unwrap_or_default();
    Ok(BillingPlanDto {
        id: row.get(0)?,
        edition: HubEdition::from_str_lossy(&edition_raw),
        name: row.get(2)?,
        description: row.get(3)?,
        price_monthly_cents: row.get(4)?,
        price_yearly_cents: row.get(5)?,
        currency: row.get(6)?,
        limits: PlanLimitsDto {
            max_devices: max_devices.max(0) as u32,
            max_groups: max_groups.max(0) as u32,
            max_mesh_groups: max_mesh_groups.max(0) as u32,
            max_domain_routes: max_domain_routes.max(0) as u32,
            max_file_bytes: max_file_bytes.max(0) as u64,
            monthly_credits,
        },
        features,
        sort_order: row.get(14)?,
        is_public: is_public != 0,
        updated_at: row.get(16)?,
    })
}

fn normalize_plan_id(raw: &str) -> Result<String, StoreError> {
    let clean = raw.trim().to_ascii_lowercase();
    if clean.is_empty()
        || clean.len() > 32
        || !clean
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-')
    {
        return Err(StoreError::InvalidInput(
            "plan_id must be 1..=32 ASCII lowercase letters, digits, '-' or '_'".into(),
        ));
    }
    Ok(clean)
}

fn get_plan_sync(conn: &Connection, plan_id: &str) -> Result<Option<BillingPlanDto>, StoreError> {
    conn.query_row(
        "SELECT id, edition, name, description, price_monthly_cents, price_yearly_cents,
                currency, max_devices, max_groups, max_mesh_groups, max_domain_routes,
                max_file_bytes, monthly_credits, features_json, sort_order, is_public, updated_at
         FROM billing_plans WHERE id = ?1",
        params![plan_id],
        read_plan_row,
    )
    .optional()
    .map_err(map_sqlite_err)
}

fn load_billing_config_sync(
    conn: &Connection,
    fallback: &BillingPublicInfo,
) -> Result<BillingPublicInfo, StoreError> {
    let raw: Option<String> = conn
        .query_row(
            "SELECT value_json FROM hub_settings WHERE key = ?1",
            params![BILLING_CONFIG_KEY],
            |r| r.get(0),
        )
        .optional()
        .map_err(map_sqlite_err)?;
    let mut cfg = match raw {
        Some(json_str) => serde_json::from_str::<BillingPublicInfo>(&json_str)
            .unwrap_or_else(|_| fallback.clone()),
        None => fallback.clone(),
    };
    cfg.subscriptions_enabled = cfg.billing_mode == BillingMode::Subscription;
    if cfg.default_plan_id.trim().is_empty() {
        cfg.default_plan_id = PLAN_FREE.to_owned();
    }
    if cfg.free_all_effective_plan_id.trim().is_empty() {
        cfg.free_all_effective_plan_id = PLAN_MAX.to_owned();
    }
    Ok(cfg)
}

impl SqliteHubStore {
    pub(super) async fn get_billing_config_impl(
        &self,
        fallback: &BillingPublicInfo,
    ) -> Result<BillingPublicInfo, StoreError> {
        let fb = fallback.clone();
        self.run(move |conn| load_billing_config_sync(conn, &fb))
            .await
    }

    pub(super) async fn update_billing_config_impl(
        &self,
        fallback: &BillingPublicInfo,
        req: &AdminUpdateBillingConfigRequest,
        now: DateTime<Utc>,
    ) -> Result<BillingPublicInfo, StoreError> {
        let fb = fallback.clone();
        let req = req.clone();
        let now_str = now.to_rfc3339();
        self.run(move |conn| {
            let mut cfg = load_billing_config_sync(conn, &fb)?;
            if let Some(edition) = req.edition {
                cfg.edition = edition;
            }
            if let Some(mode) = req.billing_mode {
                cfg.billing_mode = mode;
            }
            if let Some(default_plan_id) = req.default_plan_id {
                let clean = normalize_plan_id(&default_plan_id)?;
                if get_plan_sync(conn, &clean)?.is_none() {
                    return Err(StoreError::NotFound(format!(
                        "default_plan_id '{clean}' does not exist"
                    )));
                }
                cfg.default_plan_id = clean;
            }
            if let Some(free_all_plan_id) = req.free_all_effective_plan_id {
                let clean = normalize_plan_id(&free_all_plan_id)?;
                if get_plan_sync(conn, &clean)?.is_none() {
                    return Err(StoreError::NotFound(format!(
                        "free_all_effective_plan_id '{clean}' does not exist"
                    )));
                }
                cfg.free_all_effective_plan_id = clean;
            }
            if let Some(self_serve) = req.self_serve_checkout_enabled {
                cfg.self_serve_checkout_enabled = self_serve;
            }
            if let Some(notice) = req.notice {
                let trimmed = notice.trim();
                if trimmed.is_empty() {
                    cfg.notice = None;
                } else {
                    cfg.notice = Some(trimmed.chars().take(280).collect());
                }
            }
            cfg.subscriptions_enabled = cfg.billing_mode == BillingMode::Subscription;
            let value_json = serde_json::to_string(&cfg)
                .map_err(|e| StoreError::Storage(format!("serialize billing config: {e}")))?;
            conn.execute(
                "INSERT INTO hub_settings (key, value_json, updated_at)
                 VALUES (?1, ?2, ?3)
                 ON CONFLICT(key) DO UPDATE SET
                     value_json = excluded.value_json,
                     updated_at = excluded.updated_at",
                params![BILLING_CONFIG_KEY, value_json, now_str],
            )
            .map_err(map_sqlite_err)?;
            Ok(cfg)
        })
        .await
    }

    pub(super) async fn list_billing_plans_impl(
        &self,
        include_private: bool,
    ) -> Result<Vec<BillingPlanDto>, StoreError> {
        self.run(move |conn| {
            let sql = if include_private {
                "SELECT id, edition, name, description, price_monthly_cents, price_yearly_cents,
                        currency, max_devices, max_groups, max_mesh_groups, max_domain_routes,
                        max_file_bytes, monthly_credits, features_json, sort_order, is_public, updated_at
                 FROM billing_plans
                 ORDER BY sort_order ASC, id ASC"
            } else {
                "SELECT id, edition, name, description, price_monthly_cents, price_yearly_cents,
                        currency, max_devices, max_groups, max_mesh_groups, max_domain_routes,
                        max_file_bytes, monthly_credits, features_json, sort_order, is_public, updated_at
                 FROM billing_plans
                 WHERE is_public = 1
                 ORDER BY sort_order ASC, id ASC"
            };
            let mut stmt = conn.prepare(sql).map_err(map_sqlite_err)?;
            let rows = stmt.query_map([], read_plan_row).map_err(map_sqlite_err)?;
            let mut out = Vec::new();
            for row in rows {
                out.push(row.map_err(map_sqlite_err)?);
            }
            Ok(out)
        })
        .await
    }

    pub(super) async fn get_billing_plan_impl(
        &self,
        plan_id: &str,
    ) -> Result<Option<BillingPlanDto>, StoreError> {
        let clean = normalize_plan_id(plan_id)?;
        self.run(move |conn| get_plan_sync(conn, &clean)).await
    }

    pub(super) async fn upsert_billing_plan_impl(
        &self,
        plan_id: &str,
        req: &AdminUpsertPlanRequest,
        now: DateTime<Utc>,
    ) -> Result<BillingPlanDto, StoreError> {
        let clean_id = normalize_plan_id(plan_id)?;
        let req = req.clone();
        let now_str = now.to_rfc3339();
        self.run(move |conn| {
            let mut plan = match get_plan_sync(conn, &clean_id)? {
                Some(existing) => existing,
                None => BillingPlanDto {
                    id: clean_id.clone(),
                    edition: if clean_id == PLAN_ENTERPRISE {
                        HubEdition::Enterprise
                    } else {
                        HubEdition::PersonalSaas
                    },
                    name: clean_id.clone(),
                    description: String::new(),
                    price_monthly_cents: 0,
                    price_yearly_cents: 0,
                    currency: "CNY".to_owned(),
                    limits: PlanLimitsDto::default(),
                    features: Vec::new(),
                    sort_order: 50,
                    is_public: true,
                    updated_at: now_str.clone(),
                },
            };
            if let Some(name) = req.name {
                let t = name.trim();
                if t.is_empty() {
                    return Err(StoreError::InvalidInput("plan name cannot be empty".into()));
                }
                plan.name = t.chars().take(64).collect();
            }
            if let Some(desc) = req.description {
                plan.description = desc.trim().chars().take(280).collect();
            }
            if let Some(pm) = req.price_monthly_cents {
                if pm < 0 {
                    return Err(StoreError::InvalidInput(
                        "price_monthly_cents must be >= 0".into(),
                    ));
                }
                plan.price_monthly_cents = pm;
            }
            if let Some(py) = req.price_yearly_cents {
                if py < 0 {
                    return Err(StoreError::InvalidInput(
                        "price_yearly_cents must be >= 0".into(),
                    ));
                }
                plan.price_yearly_cents = py;
            }
            if let Some(currency) = req.currency {
                let cur = currency.trim().to_ascii_uppercase();
                if cur.len() != 3 || !cur.bytes().all(|b| b.is_ascii_uppercase()) {
                    return Err(StoreError::InvalidInput(
                        "currency must be a 3-letter ISO code (e.g. CNY, USD)".into(),
                    ));
                }
                plan.currency = cur;
            }
            if let Some(limits) = req.limits {
                if limits.monthly_credits < 0 {
                    return Err(StoreError::InvalidInput(
                        "monthly_credits must be >= 0".into(),
                    ));
                }
                plan.limits = limits;
            }
            if let Some(features) = req.features {
                let mut clean_feats: Vec<String> = features
                    .into_iter()
                    .map(|f| f.trim().to_ascii_lowercase())
                    .filter(|f| !f.is_empty() && f.len() <= 64)
                    .collect();
                clean_feats.sort();
                clean_feats.dedup();
                plan.features = clean_feats;
            }
            if let Some(sort) = req.sort_order {
                plan.sort_order = sort;
            }
            if let Some(is_public) = req.is_public {
                plan.is_public = is_public;
            }
            plan.updated_at = now_str;

            let features_json =
                serde_json::to_string(&plan.features).unwrap_or_else(|_| "[]".to_owned());
            conn.execute(
                "INSERT INTO billing_plans (
                     id, edition, name, description, price_monthly_cents, price_yearly_cents,
                     currency, max_devices, max_groups, max_mesh_groups, max_domain_routes,
                     max_file_bytes, monthly_credits, features_json, sort_order, is_public, updated_at
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17)
                 ON CONFLICT(id) DO UPDATE SET
                     edition = excluded.edition,
                     name = excluded.name,
                     description = excluded.description,
                     price_monthly_cents = excluded.price_monthly_cents,
                     price_yearly_cents = excluded.price_yearly_cents,
                     currency = excluded.currency,
                     max_devices = excluded.max_devices,
                     max_groups = excluded.max_groups,
                     max_mesh_groups = excluded.max_mesh_groups,
                     max_domain_routes = excluded.max_domain_routes,
                     max_file_bytes = excluded.max_file_bytes,
                     monthly_credits = excluded.monthly_credits,
                     features_json = excluded.features_json,
                     sort_order = excluded.sort_order,
                     is_public = excluded.is_public,
                     updated_at = excluded.updated_at",
                params![
                    plan.id,
                    plan.edition.as_str(),
                    plan.name,
                    plan.description,
                    plan.price_monthly_cents,
                    plan.price_yearly_cents,
                    plan.currency,
                    plan.limits.max_devices as i64,
                    plan.limits.max_groups as i64,
                    plan.limits.max_mesh_groups as i64,
                    plan.limits.max_domain_routes as i64,
                    plan.limits.max_file_bytes as i64,
                    plan.limits.monthly_credits,
                    features_json,
                    plan.sort_order,
                    if plan.is_public { 1i64 } else { 0i64 },
                    plan.updated_at,
                ],
            )
            .map_err(map_sqlite_err)?;
            Ok(plan)
        })
        .await
    }

    pub(super) async fn get_account_subscription_impl(
        &self,
        account_id: &str,
        default_plan_id: &str,
        now: DateTime<Utc>,
    ) -> Result<AccountSubscriptionDto, StoreError> {
        let account_id = account_id.trim().to_owned();
        let default_plan_id = default_plan_id.trim().to_owned();
        let now_str = now.to_rfc3339();
        self.run(move |conn| {
            let row = conn
                .query_row(
                    "SELECT s.account_id, s.plan_id, COALESCE(p.name, s.plan_id), s.status,
                            s.source, s.current_period_start, s.current_period_end,
                            s.cancel_at_period_end, s.updated_at
                     FROM account_subscriptions s
                     LEFT JOIN billing_plans p ON p.id = s.plan_id
                     WHERE s.account_id = ?1",
                    params![account_id],
                    |r| {
                        let cancel_flag: i64 = r.get(7)?;
                        Ok(AccountSubscriptionDto {
                            account_id: r.get(0)?,
                            plan_id: r.get(1)?,
                            plan_name: r.get(2)?,
                            status: r.get(3)?,
                            source: r.get(4)?,
                            current_period_start: r.get(5)?,
                            current_period_end: r.get(6)?,
                            cancel_at_period_end: cancel_flag != 0,
                            updated_at: r.get(8)?,
                        })
                    },
                )
                .optional()
                .map_err(map_sqlite_err)?;
            if let Some(mut sub) = row {
                if matches!(sub.status.as_str(), "active" | "trialing") {
                    if let Some(ref end_str) = sub.current_period_end {
                        if let Ok(end_dt) = DateTime::parse_from_rfc3339(end_str) {
                            if end_dt.with_timezone(&Utc) <= now {
                                sub.status = "expired".to_owned();
                            }
                        }
                    }
                }
                return Ok(sub);
            }
            let plan_name = get_plan_sync(conn, &default_plan_id)?
                .map(|p| p.name)
                .unwrap_or_else(|| default_plan_id.clone());
            Ok(AccountSubscriptionDto {
                account_id,
                plan_id: default_plan_id,
                plan_name,
                status: "active".to_owned(),
                source: "default".to_owned(),
                current_period_start: None,
                current_period_end: None,
                cancel_at_period_end: false,
                updated_at: now_str,
            })
        })
        .await
    }

    pub(super) async fn set_account_subscription_impl(
        &self,
        account_id: &str,
        req: &AdminSetAccountSubscriptionRequest,
        now: DateTime<Utc>,
    ) -> Result<AccountSubscriptionDto, StoreError> {
        let account_id = account_id.trim().to_owned();
        let plan_id = normalize_plan_id(&req.plan_id)?;
        let status = req
            .status
            .as_deref()
            .unwrap_or("active")
            .trim()
            .to_ascii_lowercase();
        if !matches!(
            status.as_str(),
            "active" | "trialing" | "past_due" | "canceled" | "expired"
        ) {
            return Err(StoreError::InvalidInput(
                "status must be active | trialing | past_due | canceled | expired".into(),
            ));
        }
        let source = req
            .source
            .as_deref()
            .unwrap_or("admin_grant")
            .trim()
            .to_ascii_lowercase();
        let duration_days = req.duration_days;
        let cancel_at_period_end = req.cancel_at_period_end.unwrap_or(false);
        let note = req.note.clone();
        let now_str = now.to_rfc3339();
        let period_start = Some(now_str.clone());
        let period_end = duration_days.and_then(|days| {
            if days <= 0 {
                None
            } else {
                Some((now + Duration::days(days.min(3650))).to_rfc3339())
            }
        });

        let grant_month = now.format("%Y-%m").to_string();
        self.run(move |conn| {
            let tx = conn.transaction().map_err(map_sqlite_err)?;
            let acc_exists: Option<i64> = tx
                .query_row(
                    "SELECT 1 FROM accounts WHERE id = ?1",
                    params![account_id],
                    |r| r.get(0),
                )
                .optional()
                .map_err(map_sqlite_err)?;
            if acc_exists.is_none() {
                return Err(StoreError::NotFound("account not found".into()));
            }
            let plan = get_plan_sync(&tx, &plan_id)?
                .ok_or_else(|| StoreError::NotFound(format!("plan '{plan_id}' not found")))?;

            tx.execute(
                "INSERT INTO account_subscriptions (
                     account_id, plan_id, status, source, current_period_start,
                     current_period_end, cancel_at_period_end, note, updated_at
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
                 ON CONFLICT(account_id) DO UPDATE SET
                     plan_id = excluded.plan_id,
                     status = excluded.status,
                     source = excluded.source,
                     current_period_start = excluded.current_period_start,
                     current_period_end = excluded.current_period_end,
                     cancel_at_period_end = excluded.cancel_at_period_end,
                     note = excluded.note,
                     updated_at = excluded.updated_at",
                params![
                    account_id,
                    plan.id,
                    status,
                    source,
                    period_start,
                    period_end,
                    if cancel_at_period_end { 1i64 } else { 0i64 },
                    note,
                    now_str,
                ],
            )
            .map_err(map_sqlite_err)?;

            // Auto-grant the plan's monthly Credits bundle once per (account, plan, YYYY-MM)
            // when activating or trialing a plan with `monthly_credits > 0`.
            if matches!(status.as_str(), "active" | "trialing") && plan.limits.monthly_credits > 0 {
                let grant_ref = format!("plan_grant:{}:{}", plan.id, grant_month);
                let already_granted: Option<i64> = tx
                    .query_row(
                        "SELECT 1 FROM billing_credit_ledger
                         WHERE account_id = ?1 AND ref_id = ?2
                         LIMIT 1",
                        params![account_id, grant_ref],
                        |r| r.get(0),
                    )
                    .optional()
                    .map_err(map_sqlite_err)?;
                if already_granted.is_none() {
                    let current: i64 = tx
                        .query_row(
                            "SELECT COALESCE(SUM(delta), 0)
                             FROM billing_credit_ledger
                             WHERE account_id = ?1",
                            params![account_id],
                            |r| r.get(0),
                        )
                        .map_err(map_sqlite_err)?;
                    let delta = plan.limits.monthly_credits;
                    let balance_after = current.saturating_add(delta);
                    let entry_id = format!("cl_{}", Uuid::new_v4().simple());
                    let reason = format!("plan_monthly_credits:{}", plan.id);
                    tx.execute(
                        "INSERT INTO billing_credit_ledger (
                             id, account_id, delta, balance_after, reason, ref_id, created_at
                         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                        params![
                            entry_id,
                            account_id,
                            delta,
                            balance_after,
                            reason,
                            grant_ref,
                            now_str
                        ],
                    )
                    .map_err(map_sqlite_err)?;
                }
            }

            tx.commit().map_err(map_sqlite_err)?;

            Ok(AccountSubscriptionDto {
                account_id,
                plan_id: plan.id,
                plan_name: plan.name,
                status,
                source,
                current_period_start: period_start,
                current_period_end: period_end,
                cancel_at_period_end,
                updated_at: now_str,
            })
        })
        .await
    }

    pub(super) async fn get_account_usage_summary_impl(
        &self,
        account_id: &str,
        now: DateTime<Utc>,
    ) -> Result<AccountUsageSummaryDto, StoreError> {
        let account_id = account_id.trim().to_owned();
        let cutoff_30d = (now - Duration::days(30)).to_rfc3339();
        self.run(move |conn| {
            let active_devices: i64 = conn
                .query_row(
                    "SELECT COUNT(*) FROM devices WHERE account_id = ?1 AND revoked_at IS NULL",
                    params![account_id],
                    |r| r.get(0),
                )
                .map_err(map_sqlite_err)?;
            let owned_groups: i64 = conn
                .query_row(
                    "SELECT COUNT(*) FROM groups WHERE owner_account_id = ?1 AND is_default = 0 AND is_account_mesh_all = 0",
                    params![account_id],
                    |r| r.get(0),
                )
                .map_err(map_sqlite_err)?;
            let owned_mesh_groups: i64 = conn
                .query_row(
                    "SELECT COUNT(*) FROM mesh_groups
                     WHERE owner_account_id = ?1 AND is_account_default = 0 AND dissolved_at IS NULL",
                    params![account_id],
                    |r| r.get(0),
                )
                .map_err(map_sqlite_err)?;
            let domain_routes: i64 = conn
                .query_row(
                    "SELECT COUNT(*) FROM domain_routes WHERE owner_account_id = ?1",
                    params![account_id],
                    |r| r.get(0),
                )
                .map_err(map_sqlite_err)?;
            let credits_balance: i64 = conn
                .query_row(
                    "SELECT COALESCE(SUM(delta), 0) FROM billing_credit_ledger WHERE account_id = ?1",
                    params![account_id],
                    |r| r.get(0),
                )
                .map_err(map_sqlite_err)?;
            let credits_used_30d: i64 = conn
                .query_row(
                    "SELECT COALESCE(SUM(-delta), 0) FROM billing_credit_ledger
                     WHERE account_id = ?1 AND delta < 0 AND created_at >= ?2",
                    params![account_id, cutoff_30d],
                    |r| r.get(0),
                )
                .map_err(map_sqlite_err)?;
            Ok(AccountUsageSummaryDto {
                active_devices: active_devices.max(0) as u32,
                owned_groups: owned_groups.max(0) as u32,
                owned_mesh_groups: owned_mesh_groups.max(0) as u32,
                domain_routes: domain_routes.max(0) as u32,
                credits_balance,
                credits_used_30d: credits_used_30d.max(0),
            })
        })
        .await
    }

    pub(super) async fn adjust_account_credits_impl(
        &self,
        account_id: &str,
        req: &AdminAdjustCreditsRequest,
        now: DateTime<Utc>,
    ) -> Result<CreditLedgerEntryDto, StoreError> {
        let account_id = account_id.trim().to_owned();
        let delta = req.delta;
        let reason = req.reason.trim().to_owned();
        if reason.is_empty() {
            return Err(StoreError::InvalidInput("reason cannot be empty".into()));
        }
        let ref_id = req.ref_id.clone();
        let now_str = now.to_rfc3339();
        let id = format!("cl_{}", Uuid::new_v4().simple());

        self.run(move |conn| {
            let tx = conn.transaction().map_err(map_sqlite_err)?;
            let acc_exists: Option<i64> = tx
                .query_row(
                    "SELECT 1 FROM accounts WHERE id = ?1",
                    params![account_id],
                    |r| r.get(0),
                )
                .optional()
                .map_err(map_sqlite_err)?;
            if acc_exists.is_none() {
                return Err(StoreError::NotFound("account not found".into()));
            }
            let current: i64 = tx
                .query_row(
                    "SELECT COALESCE(SUM(delta), 0) FROM billing_credit_ledger WHERE account_id = ?1",
                    params![account_id],
                    |r| r.get(0),
                )
                .map_err(map_sqlite_err)?;
            let balance_after = current.saturating_add(delta);
            tx.execute(
                "INSERT INTO billing_credit_ledger (id, account_id, delta, balance_after, reason, ref_id, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                params![id, account_id, delta, balance_after, reason, ref_id, now_str],
            )
            .map_err(map_sqlite_err)?;
            tx.commit().map_err(map_sqlite_err)?;
            Ok(CreditLedgerEntryDto {
                id,
                account_id,
                delta,
                balance_after,
                reason,
                ref_id,
                created_at: now_str,
            })
        })
        .await
    }

    pub(super) async fn list_account_credit_ledger_impl(
        &self,
        account_id: &str,
        limit: usize,
    ) -> Result<Vec<CreditLedgerEntryDto>, StoreError> {
        let account_id = account_id.trim().to_owned();
        let limit = limit.clamp(1, 200) as i64;
        self.run(move |conn| {
            let mut stmt = conn
                .prepare(
                    "SELECT id, account_id, delta, balance_after, reason, ref_id, created_at
                     FROM billing_credit_ledger
                     WHERE account_id = ?1
                     ORDER BY created_at DESC, rowid DESC
                     LIMIT ?2",
                )
                .map_err(map_sqlite_err)?;
            let rows = stmt
                .query_map(params![account_id, limit], |r| {
                    Ok(CreditLedgerEntryDto {
                        id: r.get(0)?,
                        account_id: r.get(1)?,
                        delta: r.get(2)?,
                        balance_after: r.get(3)?,
                        reason: r.get(4)?,
                        ref_id: r.get(5)?,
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

    pub(super) async fn list_account_node_ids_impl(
        &self,
        account_id: &str,
    ) -> Result<Vec<String>, StoreError> {
        let account_id = account_id.trim().to_owned();
        self.run(move |conn| {
            let mut stmt = conn
                .prepare(
                    "SELECT node_id FROM devices WHERE account_id = ?1 AND revoked_at IS NULL",
                )
                .map_err(map_sqlite_err)?;
            let rows = stmt
                .query_map(params![account_id], |r| r.get::<_, String>(0))
                .map_err(map_sqlite_err)?;
            let mut out = Vec::new();
            for row in rows {
                out.push(row.map_err(map_sqlite_err)?);
            }
            Ok(out)
        })
        .await
    }

    pub(super) async fn list_online_node_ids_impl(
        &self,
        now: DateTime<Utc>,
    ) -> Result<Vec<String>, StoreError> {
        let now_str = now.to_rfc3339();
        self.run(move |conn| {
            let mut stmt = conn
                .prepare(
                    "SELECT d.node_id FROM devices d
                     JOIN device_endpoints e ON e.node_id = d.node_id
                     WHERE d.revoked_at IS NULL AND e.expires_at > ?1",
                )
                .map_err(map_sqlite_err)?;
            let rows = stmt
                .query_map(params![now_str], |r| r.get::<_, String>(0))
                .map_err(map_sqlite_err)?;
            let mut out = Vec::new();
            for row in rows {
                out.push(row.map_err(map_sqlite_err)?);
            }
            Ok(out)
        })
        .await
    }

    pub(super) async fn install_enterprise_license_impl(
        &self,
        signed: &astmora_mesh::proto::SignedEnterpriseLicense,
        now: DateTime<Utc>,
    ) -> Result<(), StoreError> {
        let lic = signed.license.clone();
        let sig = signed.signature.clone();
        let raw_payload = serde_json::to_string(signed)
            .map_err(|e| StoreError::Storage(format!("serialize license: {e}")))?;
        let features_json = serde_json::to_string(&lic.features)
            .map_err(|e| StoreError::Storage(format!("serialize license features: {e}")))?;
        let issued_str = chrono::DateTime::<Utc>::from_timestamp(lic.issued_at, 0)
            .unwrap_or(now)
            .to_rfc3339();
        let expires_str = chrono::DateTime::<Utc>::from_timestamp(lic.expires_at, 0)
            .unwrap_or(now)
            .to_rfc3339();
        let installed_str = now.to_rfc3339();
        self.run(move |conn| {
            let tx = conn.transaction().map_err(map_sqlite_err)?;
            tx.execute("DELETE FROM enterprise_licenses", [])
                .map_err(map_sqlite_err)?;
            tx.execute(
                "INSERT INTO enterprise_licenses (
                    id, org_name, edition, max_seats, max_devices, features_json,
                    issued_at, expires_at, signature, raw_payload, installed_at
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
                params![
                    lic.id,
                    lic.org_name,
                    lic.edition.as_str(),
                    lic.max_seats as i64,
                    lic.max_devices as i64,
                    features_json,
                    issued_str,
                    expires_str,
                    sig,
                    raw_payload,
                    installed_str,
                ],
            )
            .map_err(map_sqlite_err)?;
            tx.commit().map_err(map_sqlite_err)?;
            Ok(())
        })
        .await
    }

    pub(super) async fn get_active_enterprise_license_impl(
        &self,
    ) -> Result<Option<astmora_mesh::proto::SignedEnterpriseLicense>, StoreError> {
        self.run(move |conn| {
            let raw: Option<String> = conn
                .query_row(
                    "SELECT raw_payload FROM enterprise_licenses ORDER BY installed_at DESC LIMIT 1",
                    [],
                    |r| r.get(0),
                )
                .optional()
                .map_err(map_sqlite_err)?;
            let Some(json_str) = raw else {
                return Ok(None);
            };
            let parsed = serde_json::from_str(&json_str)
                .map_err(|e| StoreError::Storage(format!("invalid stored enterprise license: {e}")))?;
            Ok(Some(parsed))
        })
        .await
    }

    pub(super) async fn delete_enterprise_license_impl(&self) -> Result<bool, StoreError> {
        self.run(move |conn| {
            let n = conn
                .execute("DELETE FROM enterprise_licenses", [])
                .map_err(map_sqlite_err)?;
            Ok(n > 0)
        })
        .await
    }

    pub(super) async fn get_admin_credentials_impl(
        &self,
    ) -> Result<Option<crate::store::AdminCredentialsRecord>, StoreError> {
        self.run(move |conn| {
            let raw: Option<String> = conn
                .query_row(
                    "SELECT value_json FROM hub_settings WHERE key = 'admin_credentials'",
                    [],
                    |r| r.get(0),
                )
                .optional()
                .map_err(map_sqlite_err)?;
            let Some(json_str) = raw else {
                return Ok(None);
            };
            let parsed = serde_json::from_str::<crate::store::AdminCredentialsRecord>(&json_str)
                .map_err(|e| {
                    StoreError::Storage(format!("invalid stored admin_credentials: {e}"))
                })?;
            Ok(Some(parsed))
        })
        .await
    }

    pub(super) async fn save_admin_credentials_impl(
        &self,
        creds: &crate::store::AdminCredentialsRecord,
    ) -> Result<(), StoreError> {
        let json_str = serde_json::to_string(creds)
            .map_err(|e| StoreError::Storage(format!("serialize admin_credentials: {e}")))?;
        let updated_at = creds.updated_at.clone();
        self.run(move |conn| {
            conn.execute(
                "INSERT INTO hub_settings (key, value_json, updated_at)
                 VALUES ('admin_credentials', ?1, ?2)
                 ON CONFLICT(key) DO UPDATE SET value_json = excluded.value_json, updated_at = excluded.updated_at",
                params![json_str, updated_at],
            )
            .map_err(map_sqlite_err)?;
            Ok(())
        })
        .await
    }

    pub(super) async fn get_gateway_bridge_config_impl(
        &self,
        fallback: &super::GatewayBridgeConfig,
    ) -> Result<super::GatewayBridgeConfig, StoreError> {
        let fb = fallback.clone();
        self.run(move |conn| {
            let raw: Option<String> = conn
                .query_row(
                    "SELECT value_json FROM hub_settings WHERE key = ?1",
                    params![GATEWAY_BRIDGE_CONFIG_KEY],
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

    pub(super) async fn save_gateway_bridge_config_impl(
        &self,
        cfg: &super::GatewayBridgeConfig,
        now: DateTime<Utc>,
    ) -> Result<super::GatewayBridgeConfig, StoreError> {
        let saved = cfg.clone();
        let raw = serde_json::to_string(&saved)
            .map_err(|e| StoreError::Storage(format!("serialize gateway config: {e}")))?;
        let now_str = now.to_rfc3339();
        self.run(move |conn| {
            conn.execute(
                "INSERT INTO hub_settings (key, value_json, updated_at)
                 VALUES (?1, ?2, ?3)
                 ON CONFLICT(key) DO UPDATE SET
                    value_json = excluded.value_json,
                    updated_at = excluded.updated_at",
                params![GATEWAY_BRIDGE_CONFIG_KEY, raw, now_str],
            )
            .map_err(map_sqlite_err)?;
            Ok(saved)
        })
        .await
    }

    pub(super) async fn get_account_gateway_key_impl(
        &self,
        account_id: &str,
    ) -> Result<Option<super::AccountGatewayKeyRecord>, StoreError> {
        let account_id = account_id.trim().to_owned();
        self.run(move |conn| {
            conn.query_row(
                "SELECT account_id, router_key_id, api_key, key_prefix, depleted, updated_at
                 FROM account_gateway_keys WHERE account_id = ?1",
                params![account_id],
                |r| {
                    Ok(super::AccountGatewayKeyRecord {
                        account_id: r.get(0)?,
                        router_key_id: r.get(1)?,
                        api_key: r.get(2)?,
                        key_prefix: r.get(3)?,
                        depleted: r.get::<_, i64>(4)? != 0,
                        updated_at: r.get(5)?,
                    })
                },
            )
            .optional()
            .map_err(map_sqlite_err)
        })
        .await
    }

    pub(super) async fn upsert_account_gateway_key_impl(
        &self,
        rec: &super::AccountGatewayKeyRecord,
    ) -> Result<(), StoreError> {
        let rec = rec.clone();
        self.run(move |conn| {
            conn.execute(
                "INSERT INTO account_gateway_keys (account_id, router_key_id, api_key, key_prefix, depleted, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                 ON CONFLICT(account_id) DO UPDATE SET
                    router_key_id = excluded.router_key_id,
                    api_key = excluded.api_key,
                    key_prefix = excluded.key_prefix,
                    depleted = excluded.depleted,
                    updated_at = excluded.updated_at",
                params![
                    rec.account_id,
                    rec.router_key_id,
                    rec.api_key,
                    rec.key_prefix,
                    if rec.depleted { 1 } else { 0 },
                    rec.updated_at
                ],
            )
            .map_err(map_sqlite_err)?;
            Ok(())
        })
        .await
    }

    pub(super) async fn count_account_gateway_keys_impl(&self) -> Result<usize, StoreError> {
        self.run(|conn| {
            let n: i64 = conn
                .query_row("SELECT COUNT(*) FROM account_gateway_keys", [], |r| r.get(0))
                .map_err(map_sqlite_err)?;
            Ok(n.max(0) as usize)
        })
        .await
    }

    pub(super) async fn list_provisioned_gateway_account_ids_impl(
        &self,
    ) -> Result<Vec<String>, StoreError> {
        self.run(|conn| {
            let mut stmt = conn
                .prepare("SELECT account_id FROM account_gateway_keys ORDER BY updated_at DESC")
                .map_err(map_sqlite_err)?;
            let rows = stmt
                .query_map([], |r| r.get::<_, String>(0))
                .map_err(map_sqlite_err)?;
            rows.collect::<Result<Vec<_>, _>>().map_err(map_sqlite_err)
        })
        .await
    }

    pub(super) async fn consume_account_credits_impl(
        &self,
        account_id: &str,
        credits: i64,
        reason: &str,
        ref_id: &str,
        now: DateTime<Utc>,
    ) -> Result<(CreditLedgerEntryDto, bool), StoreError> {
        let account_id = account_id.trim().to_owned();
        let reason = reason.trim().to_owned();
        let ref_id = ref_id.trim().to_owned();
        if credits <= 0 {
            return Err(StoreError::InvalidInput("credits must be > 0".into()));
        }
        if ref_id.is_empty() {
            return Err(StoreError::InvalidInput("ref_id cannot be empty".into()));
        }
        let now_str = now.to_rfc3339();
        let id = format!("cl_{}", Uuid::new_v4().simple());

        self.run(move |conn| {
            let tx = conn.transaction().map_err(map_sqlite_err)?;
            let existing: Option<CreditLedgerEntryDto> = tx
                .query_row(
                    "SELECT id, account_id, delta, balance_after, reason, ref_id, created_at
                     FROM billing_credit_ledger
                     WHERE account_id = ?1 AND ref_id = ?2
                     LIMIT 1",
                    params![account_id, ref_id],
                    |r| {
                        Ok(CreditLedgerEntryDto {
                            id: r.get(0)?,
                            account_id: r.get(1)?,
                            delta: r.get(2)?,
                            balance_after: r.get(3)?,
                            reason: r.get(4)?,
                            ref_id: r.get(5)?,
                            created_at: r.get(6)?,
                        })
                    },
                )
                .optional()
                .map_err(map_sqlite_err)?;
            if let Some(entry) = existing {
                return Ok((entry, false));
            }
            let acc_exists: Option<i64> = tx
                .query_row(
                    "SELECT 1 FROM accounts WHERE id = ?1",
                    params![account_id],
                    |r| r.get(0),
                )
                .optional()
                .map_err(map_sqlite_err)?;
            if acc_exists.is_none() {
                return Err(StoreError::NotFound("account not found".into()));
            }
            let current: i64 = tx
                .query_row(
                    "SELECT COALESCE(SUM(delta), 0) FROM billing_credit_ledger WHERE account_id = ?1",
                    params![account_id],
                    |r| r.get(0),
                )
                .map_err(map_sqlite_err)?;
            let delta = -credits;
            let balance_after = current.saturating_add(delta);
            tx.execute(
                "INSERT INTO billing_credit_ledger (id, account_id, delta, balance_after, reason, ref_id, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                params![id, account_id, delta, balance_after, reason, Some(ref_id.clone()), now_str],
            )
            .map_err(map_sqlite_err)?;
            tx.commit().map_err(map_sqlite_err)?;
            Ok((
                CreditLedgerEntryDto {
                    id,
                    account_id,
                    delta,
                    balance_after,
                    reason,
                    ref_id: Some(ref_id),
                    created_at: now_str,
                },
                true,
            ))
        })
        .await
    }
}
