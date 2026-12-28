//! 额度分级预警与额度感知选路的冷却决策（#79）。
//!
//! 在 #78 的实时额度探针之上：
//! - `AlertLevel`：按剩余百分比分级（ok → warn → critical → exhausted）；
//! - `QuotaAlerts`：配置（周期、阈值、硬切阈值、可选 webhook），巡检周期在 `main.rs` 里驱动；
//! - `QuotaGuard`：状态跃迁去重的预警记录（同上游同级别不刷屏，恢复发恢复事件），
//!   以及把「额度耗尽 / 低于硬切阈值」翻译成 `Health::hold` 冷却（`reset_at` 精确解冻，兜底固定冷却）。
//!
//! 纯函数部分（`classify` / `depletion_hold` / `weighted_order`）与 IO 解耦，全部可单测。

use crate::gateway::config::QuotaAlerts;
use crate::gateway::quota::QuotaSnapshot;
use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// 无 `reset_at` 时的兜底冷却：比 `upstream_hold::QUOTA_CAP` 略长，
/// 周期套餐打满后等一个探测窗口再解冻。
pub const DEPLETED_FALLBACK_COOLDOWN: Duration = Duration::from_secs(15 * 60);

/// 预警级别。数值越小越严重（Ord 按声明顺序，Exhausted 最前）。
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, serde::Serialize)]
pub enum AlertLevel {
    /// 额度耗尽（0 或低于硬切阈值）。
    Exhausted,
    /// 低于 critical 阈值（默认 5%）。
    Critical,
    /// 低于 warn 阈值（默认 20%）。
    Warn,
    /// 正常。仅用于内部跃迁判定，不产生事件。
    Ok,
}

impl AlertLevel {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Exhausted => "exhausted",
            Self::Critical => "critical",
            Self::Warn => "warn",
            Self::Ok => "ok",
        }
    }
}

/// 按剩余百分比 + 配置阈值分级。无额度数据返回 Ok（不做无中生有的预警）。
pub fn classify(snapshot: Option<&QuotaSnapshot>, alerts: &QuotaAlerts) -> AlertLevel {
    let Some(snapshot) = snapshot else {
        return AlertLevel::Ok;
    };
    let percent =
        snapshot
            .remaining_percent
            .or_else(|| match (snapshot.total, snapshot.remaining) {
                (Some(total), Some(remaining)) if total > 0.0 => {
                    Some((remaining / total * 100.0).clamp(0.0, 100.0))
                }
                _ => None,
            });
    let Some(percent) = percent else {
        // 只有 remaining 且已经归零：视为耗尽。
        if snapshot.remaining.is_some_and(|remaining| remaining <= 0.0) {
            return AlertLevel::Exhausted;
        }
        return AlertLevel::Ok;
    };
    if percent <= alerts.depleted_percent {
        return AlertLevel::Exhausted;
    }
    if percent <= alerts.critical_percent {
        return AlertLevel::Critical;
    }
    if percent <= alerts.warn_percent {
        return AlertLevel::Warn;
    }
    AlertLevel::Ok
}

/// 额度耗尽 / 低于硬切阈值时的冷却决策。
/// 优先用上游 `reset_at` 精确解冻；无 `reset_at` 或 reset_at 已过期 / 太远时退回固定冷却。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DepletionHold {
    pub duration: Duration,
    /// 是否来自上游 reset_at（面板展示「精确解冻」用）。
    pub precise: bool,
}

pub fn depletion_hold(
    snapshot: Option<&QuotaSnapshot>,
    alerts: &QuotaAlerts,
) -> Option<DepletionHold> {
    let snapshot = snapshot?;
    let level = classify(Some(snapshot), alerts);
    if level != AlertLevel::Exhausted {
        return None;
    }
    let now = now_unix();
    if let Some(reset_at) = snapshot.reset_at {
        if reset_at > now {
            let duration = Duration::from_secs((reset_at - now) as u64);
            // 遥远到期（如月套餐还剩 30 天却显示耗尽）不当作精确解冻，退回固定冷却。
            if duration.as_secs() <= alerts.max_reset_hold_secs {
                return Some(DepletionHold {
                    duration,
                    precise: true,
                });
            }
        }
    }
    Some(DepletionHold {
        duration: DEPLETED_FALLBACK_COOLDOWN,
        precise: false,
    })
}

/// 活跃预警行（`/api/status` 与 `/api/admin/quotas` 的 `alerts` 摘要）。
#[derive(Clone, Debug, serde::Serialize)]
pub struct ActiveAlert {
    pub upstream: String,
    pub level: AlertLevel,
    pub remaining_percent: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reset_at: Option<i64>,
}

/// 状态跃迁去重的预警记录器。
/// 同上游同级别只在跃迁时返回事件；恢复（回到 Ok）返回恢复事件。
#[derive(Default)]
pub struct QuotaGuard {
    inner: Mutex<HashMap<String, AlertLevel>>,
}

/// 一次跃迁产生的待发事件（kind 供事件流与 webhook 共用）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AlertTransition {
    pub upstream: String,
    pub from: AlertLevel,
    pub to: AlertLevel,
    /// `quota_warn` | `quota_critical` | `quota_depleted` | `quota_recovered`。
    pub kind: &'static str,
}

impl QuotaGuard {
    pub fn new() -> Self {
        Self::default()
    }

    /// 记录一次巡检结果，返回跃迁（None = 同级别，去重不刷屏）。
    pub fn observe(&self, upstream: &str, level: AlertLevel) -> Option<AlertTransition> {
        let mut map = self.inner.lock().unwrap();
        let previous = map.get(upstream).copied().unwrap_or(AlertLevel::Ok);
        if previous == level {
            return None;
        }
        map.insert(upstream.to_string(), level);
        if level == AlertLevel::Ok {
            // 只在之前确实低于 Ok 时才发恢复。
            return (previous < AlertLevel::Ok).then_some(AlertTransition {
                upstream: upstream.to_string(),
                from: previous,
                to: level,
                kind: "quota_recovered",
            });
        }
        let kind = match level {
            AlertLevel::Exhausted => "quota_depleted",
            AlertLevel::Critical => "quota_critical",
            AlertLevel::Warn => "quota_warn",
            AlertLevel::Ok => unreachable!("handled above"),
        };
        Some(AlertTransition {
            upstream: upstream.to_string(),
            from: previous,
            to: level,
            kind,
        })
    }

    /// 当前活跃（非 Ok）预警快照，按严重程度排序。
    pub fn active(&self) -> Vec<(String, AlertLevel)> {
        let map = self.inner.lock().unwrap();
        let mut rows: Vec<_> = map
            .iter()
            .filter(|(_, level)| **level < AlertLevel::Ok)
            .map(|(name, level)| (name.clone(), *level))
            .collect();
        rows.sort();
        rows
    }
}

/// 剩余百分比高者在前；无数据者保持相对位置垫底（稳定排序）。
pub fn weighted_order_by_percent(percents: &[Option<f64>]) -> Vec<usize> {
    let mut order: Vec<usize> = (0..percents.len()).collect();
    // 稳定排序：percent 降序；None 排最后（保留原相对顺序）。
    order.sort_by(|left, right| {
        let left_percent = percents[*left];
        let right_percent = percents[*right];
        let left_rank = left_percent.unwrap_or(f64::NEG_INFINITY);
        let right_rank = right_percent.unwrap_or(f64::NEG_INFINITY);
        right_rank
            .partial_cmp(&left_rank)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    order
}

/// 供 tier 摘要：全渠道可用性分档（正常 / 吃紧 / 受限）。
pub fn recommended_tier(levels: &[AlertLevel]) -> &'static str {
    if levels.is_empty() {
        return "normal";
    }
    if levels.contains(&AlertLevel::Exhausted) {
        return "restricted";
    }
    if levels.iter().any(|level| *level <= AlertLevel::Critical) {
        return "tight";
    }
    "normal"
}

fn now_unix() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// 巡检一次全部上游：拉额度 → 分级 → 跃迁去重 → 耗尽时置冷却。
/// 返回活跃预警与跃迁（供事件流与 webhook）。供 `main.rs` 周期任务与单测复用。
pub async fn patrol(state: &crate::gateway::state::GatewayState) -> (Vec<ActiveAlert>, Vec<AlertTransition>) {
    let upstreams = state.cfg.read().unwrap().upstreams.clone();
    let alerts_cfg = state.cfg.read().unwrap().quota_alerts.clone();
    let mut transitions = Vec::new();
    let mut rows: Vec<(usize, ActiveAlert)> = Vec::new();
    for (idx, upstream) in upstreams.iter().enumerate() {
        // 巡检复用缓存（60s TTL），避免周期任务自己打爆上游额度端点。
        let (snapshot, error) =
            crate::gateway::quota::fetch_upstream_quota(&state.client, &state.quotas, upstream, false).await;
        if error.is_some() {
            continue;
        }
        let level = classify(snapshot.as_ref(), &alerts_cfg);
        if let Some(transition) = state.quota_guard.observe(&upstream.name, level) {
            transitions.push(transition);
        }
        if let Some(hold) = depletion_hold(snapshot.as_ref(), &alerts_cfg) {
            // 已在同级别停用窗口内则不重复 hold（Health::hold 返回 false）。
            if state.health.hold(&upstream.name, hold.duration, 429) {
                tracing::info!(
                    upstream = %upstream.name,
                    duration_secs = hold.duration.as_secs(),
                    precise = hold.precise,
                    "quota-aware routing: upstream depleted, cooling down"
                );
            }
        }
        if level < AlertLevel::Ok {
            rows.push((
                idx,
                ActiveAlert {
                    upstream: upstream.name.clone(),
                    level,
                    remaining_percent: snapshot.as_ref().and_then(|s| s.remaining_percent),
                    reset_at: snapshot.as_ref().and_then(|s| s.reset_at),
                },
            ));
        }
    }
    rows.sort_by_key(|(idx, _)| *idx);
    (rows.into_iter().map(|(_, row)| row).collect(), transitions)
}

/// 把活跃预警与耗尽摘要拼进 JSON（`/api/status` 与 `/api/admin/quotas` 共用）。
pub fn alerts_summary(
    state: &crate::gateway::state::GatewayState,
) -> (Vec<serde_json::Value>, Vec<serde_json::Value>, &'static str) {
    let alerts_cfg = state.cfg.read().unwrap().quota_alerts.clone();
    let upstreams = state.cfg.read().unwrap().upstreams.clone();
    let levels: Vec<AlertLevel> = upstreams
        .iter()
        .map(|upstream| {
            let plan = crate::gateway::quota::plan_for(upstream);
            if plan.provider.is_none() {
                return AlertLevel::Ok;
            }
            state
                .quota_guard
                .active()
                .into_iter()
                .find(|(name, _)| name == &upstream.name)
                .map(|(_, level)| level)
                .unwrap_or(AlertLevel::Ok)
        })
        .collect();
    let alerts: Vec<serde_json::Value> = state
        .quota_guard
        .active()
        .into_iter()
        .map(|(upstream, level)| {
            serde_json::json!({
                "upstream": upstream,
                "level": level.as_str(),
            })
        })
        .collect();
    let depleted: Vec<serde_json::Value> = state
        .health
        .snapshot()
        .into_iter()
        .filter(|(_, st)| st.held && st.hold_status == 429 && st.cooldown_until.is_some())
        .map(|(name, _)| serde_json::json!({ "upstream": name }))
        .collect();
    let _ = alerts_cfg;
    (alerts, depleted, recommended_tier(&levels))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gateway::config::QuotaAlerts;
    use crate::gateway::quota::QuotaSnapshot;

    fn alerts_config() -> QuotaAlerts {
        QuotaAlerts {
            interval_secs: 60,
            warn_percent: 20.0,
            critical_percent: 5.0,
            depleted_percent: 2.0,
            max_reset_hold_secs: 6 * 3600,
            webhook: None,
        }
    }

    fn snapshot(percent: f64, reset_at: Option<i64>) -> QuotaSnapshot {
        QuotaSnapshot {
            total: Some(100.0),
            used: Some(100.0 - percent),
            remaining: Some(percent),
            remaining_percent: Some(percent),
            reset_at,
            period: None,
        }
    }

    #[test]
    fn classify_uses_threshold_ladder() {
        let cfg = alerts_config();
        assert_eq!(classify(None, &cfg), AlertLevel::Ok);
        assert_eq!(classify(Some(&snapshot(50.0, None)), &cfg), AlertLevel::Ok);
        assert_eq!(
            classify(Some(&snapshot(20.0, None)), &cfg),
            AlertLevel::Warn
        );
        assert_eq!(
            classify(Some(&snapshot(5.0, None)), &cfg),
            AlertLevel::Critical
        );
        assert_eq!(
            classify(Some(&snapshot(2.0, None)), &cfg),
            AlertLevel::Exhausted
        );
        assert_eq!(
            classify(Some(&snapshot(0.0, None)), &cfg),
            AlertLevel::Exhausted
        );
    }

    #[test]
    fn classify_derives_percent_from_total_and_remaining() {
        let cfg = alerts_config();
        let mut s = snapshot(30.0, None);
        s.remaining_percent = None;
        assert_eq!(classify(Some(&s), &cfg), AlertLevel::Ok);
        s.remaining_percent = None;
        s.remaining = Some(80.0);
        s.total = Some(1000.0);
        assert_eq!(classify(Some(&s), &cfg), AlertLevel::Warn);
    }

    #[test]
    fn guard_dedupes_same_level_and_emits_recovery() {
        let guard = QuotaGuard::new();
        // Ok → Warn：跃迁。
        let first = guard.observe("mm", AlertLevel::Warn).unwrap();
        assert_eq!(first.kind, "quota_warn");
        assert_eq!(first.from, AlertLevel::Ok);
        // 同级别：去重。
        assert!(guard.observe("mm", AlertLevel::Warn).is_none());
        // 升级：再发一次（级别变化）。
        let worse = guard.observe("mm", AlertLevel::Critical).unwrap();
        assert_eq!(worse.kind, "quota_critical");
        // 恢复：发恢复事件。
        let recovered = guard.observe("mm", AlertLevel::Ok).unwrap();
        assert_eq!(recovered.kind, "quota_recovered");
        // 恢复后再巡检 Ok：不再发。
        assert!(guard.observe("mm", AlertLevel::Ok).is_none());
        assert!(guard.active().is_empty());
    }

    #[test]
    fn guard_recovery_requires_prior_alert() {
        let guard = QuotaGuard::new();
        assert!(guard.observe("fresh", AlertLevel::Ok).is_none());
        assert!(guard.active().is_empty());
    }

    #[test]
    fn guard_escalation_between_alert_levels_does_not_drop_the_worse_one() {
        let guard = QuotaGuard::new();
        guard.observe("a", AlertLevel::Warn);
        guard.observe("a", AlertLevel::Critical);
        let active = guard.active();
        assert_eq!(active.len(), 1);
        assert_eq!(active[0].1, AlertLevel::Critical);
    }

    #[test]
    fn depletion_hold_prefers_reset_at() {
        let cfg = alerts_config();
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs() as i64;
        let hold = depletion_hold(Some(&snapshot(0.0, Some(now + 600))), &cfg).unwrap();
        assert!(hold.precise);
        assert!((hold.duration.as_secs() as i64 - 600).abs() <= 2);

        // reset_at 已过期：退回固定冷却。
        let stale = depletion_hold(Some(&snapshot(0.0, Some(now - 60))), &cfg).unwrap();
        assert!(!stale.precise);
        assert_eq!(stale.duration, DEPLETED_FALLBACK_COOLDOWN);

        // 无 reset_at：固定冷却。
        let none = depletion_hold(Some(&snapshot(0.0, None)), &cfg).unwrap();
        assert!(!none.precise);
        assert_eq!(none.duration, DEPLETED_FALLBACK_COOLDOWN);

        // 未耗尽：不停用。
        assert!(depletion_hold(Some(&snapshot(10.0, None)), &cfg).is_none());
        assert!(depletion_hold(None, &cfg).is_none());
    }

    #[test]
    fn depletion_hold_rejects_distant_reset_at() {
        let cfg = alerts_config();
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs() as i64;
        // 月套餐还剩 3 天却报告耗尽：不算精确解冻。
        let hold = depletion_hold(Some(&snapshot(0.0, Some(now + 3 * 86_400))), &cfg).unwrap();
        assert!(!hold.precise);
        assert_eq!(hold.duration, DEPLETED_FALLBACK_COOLDOWN);
    }

    #[test]
    fn weighted_order_prefers_richer_remaining() {
        let percents = vec![Some(10.0), Some(80.0), None, Some(45.0)];
        assert_eq!(weighted_order_by_percent(&percents), vec![1, 3, 0, 2]);
    }

    #[test]
    fn weighted_order_keeps_stability_for_unknowns() {
        assert_eq!(weighted_order_by_percent(&[None, None]), vec![0, 1]);
    }

    #[tokio::test]
    async fn patrol_dedupes_repeats_and_emits_recovery_when_quota_returns() {
        use crate::gateway::state::GatewayState;
        use std::sync::{Arc, RwLock};

        // mock 上游：第一次剩余 0（耗尽），第二次剩余 50（恢复）。
        let payload = Arc::new(std::sync::Mutex::new(serde_json::json!({
            "totalQuota": 1000,
            "usedQuota": 1000,
            "remainingQuota": 0
        })));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let app = axum::Router::new().route(
            "/quota",
            axum::routing::get({
                let payload = payload.clone();
                move || {
                    let payload = payload.clone();
                    async move { axum::Json(payload.lock().unwrap().clone()) }
                }
            }),
        );
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

        let config_text = format!(
            "listen: 127.0.0.1:0\ndb_path: ':memory:'\nadmin_token: test\nupstreams:\n- name: relay\n  base_url: 'http://127.0.0.1'\n  api_key: patrol-secret\n  models: [m]\n  quota: {{provider: glm_coding_plan, quota_url: 'http://{addr}/quota'}}"
        );
        let config: crate::gateway::config::GatewayEngineConfig = serde_yaml::from_str(&config_text).unwrap();
        let state = GatewayState {
            cfg: Arc::new(RwLock::new(config)),
            key_seal_secret: "test-secret".into(),
            health: Arc::new(crate::gateway::router::Health::default()),
            log: Arc::new(crate::gateway::router::RequestLog::new(10)),
            store: Arc::new(crate::gateway::store::Store::open_in_memory().unwrap()),
            client: reqwest::Client::new(),
            accounts: Arc::new(crate::gateway::accounts::AccountStore::new()),
            oauth: Arc::new(crate::gateway::oauth::OauthLogin::new()),
            model_refresh: Arc::new(crate::gateway::state::ModelRefreshState::default()),
            events: Arc::new(crate::gateway::state::EventLog::new(30)),
            quotas: Arc::new(crate::gateway::quota::QuotaCache::new()),
            quota_guard: Arc::new(QuotaGuard::new()),
            billing_hook: None,
        };

        // 第一次巡检：耗尽 → depleted 事件 + hold。
        let (alerts, transitions) = patrol(&state).await;
        assert_eq!(transitions.len(), 1);
        assert_eq!(transitions[0].kind, "quota_depleted");
        assert_eq!(alerts.len(), 1);
        assert_eq!(state.health.active_hold("relay"), Some(429));

        // 第二次巡检（同样耗尽，缓存 60s 内复用）：去重，无新事件。
        let (alerts, transitions) = patrol(&state).await;
        assert!(transitions.is_empty());
        assert_eq!(alerts.len(), 1);

        // 上游恢复额度：下一次巡检发恢复事件，hold 不再续期。
        *payload.lock().unwrap() = serde_json::json!({
            "totalQuota": 1000,
            "usedQuota": 500,
            "remainingQuota": 500
        });
        // 清缓存强制重新拉取。
        state.quotas.insert_test(
            &crate::gateway::quota::plan_for(&state.cfg.read().unwrap().upstreams[0]).cache_key,
            crate::gateway::quota::QuotaSnapshot {
                total: Some(1000.0),
                remaining: Some(500.0),
                remaining_percent: Some(50.0),
                ..Default::default()
            },
        );
        let (alerts, transitions) = patrol(&state).await;
        assert_eq!(transitions.len(), 1);
        assert_eq!(transitions[0].kind, "quota_recovered");
        assert!(alerts.is_empty());
    }

    #[test]
    fn recommended_tier_reflects_worst_level() {
        assert_eq!(recommended_tier(&[]), "normal");
        assert_eq!(
            recommended_tier(&[AlertLevel::Ok, AlertLevel::Warn]),
            "normal"
        );
        assert_eq!(
            recommended_tier(&[AlertLevel::Ok, AlertLevel::Critical]),
            "tight"
        );
        assert_eq!(
            recommended_tier(&[AlertLevel::Warn, AlertLevel::Exhausted]),
            "restricted"
        );
    }
}
