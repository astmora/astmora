use crate::gateway::config::{GatewayEngineConfig, RouteStrategy, Upstream};
use crate::gateway::quota::QuotaCache;
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::RwLock;
use std::time::{Duration, Instant};

/// 上游健康状态。连接失败累计两次后冷却；封禁和配额耗尽立刻停用。
#[derive(Default)]
pub struct Health {
    state: RwLock<HashMap<String, UpstreamState>>,
    /// 轮询用的请求序号。故障转移不读取它。
    turn: AtomicU64,
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct UpstreamState {
    pub consecutive_failures: u32,
    pub cooldown_until: Option<Instant>,
    pub last_latency_ms: Option<u64>,
    /// 封禁或配额耗尽。冷却结束前转发直接跳过。
    pub held: bool,
    pub hold_status: u16,
}

impl UpstreamState {
    fn new() -> Self {
        Self {
            consecutive_failures: 0,
            cooldown_until: None,
            last_latency_ms: None,
            held: false,
            hold_status: 0,
        }
    }
}

impl Health {
    /// 返回是否刚从冷却/停用状态恢复。
    pub fn record_success(&self, name: &str, latency_ms: u64) -> bool {
        let mut m = self.state.write().unwrap();
        let s = m.entry(name.to_string()).or_insert_with(UpstreamState::new);
        let now = Instant::now();
        let was_degraded = s.held || s.cooldown_until.is_some_and(|until| now < until);
        s.consecutive_failures = 0;
        s.cooldown_until = None;
        s.last_latency_ms = Some(latency_ms);
        s.held = false;
        s.hold_status = 0;
        was_degraded
    }

    /// 首次进入冷却窗口时返回累计失败次数，便于推送告警事件而不刷屏。
    pub fn record_failure(&self, name: &str, cooldown: Duration) -> Option<u32> {
        let mut m = self.state.write().unwrap();
        let s = m.entry(name.to_string()).or_insert_with(UpstreamState::new);
        let now = Instant::now();
        if s.held && s.cooldown_until.is_some_and(|until| now < until) {
            return None;
        }
        let was_cooling = s.cooldown_until.is_some_and(|until| now < until);
        s.consecutive_failures += 1;
        if s.consecutive_failures >= 2 {
            s.cooldown_until = Some(now + cooldown);
            if !was_cooling {
                return Some(s.consecutive_failures);
            }
        }
        None
    }

    /// 封禁或配额耗尽：立刻停用，不累计两次。首次停用或状态码变化时返回 true。
    pub fn hold(&self, name: &str, duration: Duration, status: u16) -> bool {
        let mut m = self.state.write().unwrap();
        let s = m.entry(name.to_string()).or_insert_with(UpstreamState::new);
        let now = Instant::now();
        let was_active_hold =
            s.held && s.cooldown_until.is_some_and(|until| now < until) && s.hold_status == status;
        s.consecutive_failures = s.consecutive_failures.saturating_add(1);
        s.cooldown_until = Some(now + duration);
        s.held = true;
        s.hold_status = status;
        !was_active_hold
    }

    /// 仍在停用窗口内时返回当时的 HTTP 状态。
    pub fn active_hold(&self, name: &str) -> Option<u16> {
        let m = self.state.read().unwrap();
        let state = m.get(name)?;
        if !state.held {
            return None;
        }
        let until = state.cooldown_until?;
        if Instant::now() < until {
            Some(state.hold_status)
        } else {
            None
        }
    }

    pub fn snapshot(&self) -> Vec<(String, UpstreamState)> {
        let m = self.state.read().unwrap();
        let mut v: Vec<_> = m.iter().map(|(k, s)| (k.clone(), *s)).collect();
        v.sort();
        v
    }

    fn next_turn(&self) -> u64 {
        self.turn.fetch_add(1, Ordering::Relaxed)
    }

    pub(crate) fn in_cooldown(&self, name: &str) -> bool {
        let m = self.state.read().unwrap();
        m.get(name)
            .and_then(|s| s.cooldown_until)
            .map(|t| Instant::now() < t)
            .unwrap_or(false)
    }

    pub(crate) fn clear_health(&self, name: &str) {
        let mut m = self.state.write().unwrap();
        m.remove(name);
    }
}

/// Returns `true` when at least one enabled, non-held, non-cooling upstream can serve `model`.
pub fn has_available_upstream(cfg: &GatewayEngineConfig, health: &Health, model: &str) -> bool {
    let candidates: Vec<&Upstream> = match explicit_route(cfg, model) {
        Some((_, chain)) => chain.into_iter().map(|c| c.upstream).collect(),
        None => cfg
            .upstreams
            .iter()
            .filter(|u| {
                u.enabled
                    && !u.is_model_excluded(model)
                    && u.models.iter().any(|id| id == model)
            })
            .collect(),
    };
    candidates
        .into_iter()
        .any(|u| u.enabled && health.active_hold(&u.name).is_none() && !health.in_cooldown(&u.name))
}

/// 一次尝试：上游，以及要写进请求体的模型 ID。
pub struct Choice<'a> {
    pub upstream: &'a Upstream,
    pub model: String,
}

/// 按精确模型 ID 选上游。
/// 保存过的路由按每一跳的厂商和模型走：故障转移从第一跳开始，轮询每次从下一跳开始。
/// 失败或冷却的供应商排到后面，请求仍会继续试下一跳。
/// 封禁或配额停用的上游也留在列表末尾，由转发直接跳过，避免这里变成「没有上游」。
/// 没有路由时，配置里先出现的供应商是默认，模型 ID 保持原样，其余同名模型按优先级兜底。
/// 通配规则不匹配。没有任何候选时返回空。
pub fn select<'a>(
    cfg: &'a GatewayEngineConfig,
    health: &Health,
    model: &str,
    quotas: &QuotaCache,
) -> Vec<Choice<'a>> {
    let (strategy, mut matched) = match explicit_route(cfg, model) {
        Some(route) => route,
        None => {
            let mut matched: Vec<Choice> = cfg
                .upstreams
                .iter()
                .filter(|upstream| {
                    upstream.enabled
                        && !upstream.is_model_excluded(model)
                        && upstream.models.iter().any(|id| id == model)
                })
                .map(|upstream| Choice {
                    upstream,
                    model: model.to_string(),
                })
                .collect();
            if matched.is_empty() {
                return Vec::new();
            }
            let default_name = matched[0].upstream.name.clone();
            matched.sort_by(|left, right| {
                let rank = |choice: &Choice| {
                    let primary = if choice.upstream.name == default_name {
                        0
                    } else {
                        1
                    };
                    (primary, choice.upstream.priority)
                };
                rank(left).cmp(&rank(right))
            });
            (RouteStrategy::Failover, matched)
        }
    };
    if matched.is_empty() {
        return Vec::new();
    }
    let start = match strategy {
        RouteStrategy::RoundRobin if matched.len() > 1 => {
            health.next_turn() as usize % matched.len()
        }
        _ => 0,
    };
    matched.rotate_left(start);
    // 额度感知选路（#79）：同优先级候选按剩余额度比例降序重排（无数据渠道保持原相对顺序垫底），
    // 优先消耗余量充裕的套餐；耗尽渠道已被巡检 hold，兜底按 cooldown 排后。
    reorder_by_remaining_quota(&mut matched, quotas);
    let (mut ok, cooled): (Vec<_>, Vec<_>) = matched
        .into_iter()
        .partition(|choice| !health.in_cooldown(&choice.upstream.name));
    ok.extend(cooled);
    ok
}

/// 按上游剩余额度对候选做稳定降序重排（#79）。只重排同 priority 分组内部，
/// 不同 priority 之间的顺序保持配置原意（priority 是更强的信号）。
fn reorder_by_remaining_quota(choices: &mut [Choice], quotas: &QuotaCache) {
    if choices.len() < 2 {
        return;
    }
    let priorities: Vec<u32> = choices
        .iter()
        .map(|choice| choice.upstream.priority)
        .collect();
    let mut idx = 0;
    while idx < choices.len() {
        let priority = priorities[idx];
        let mut end = idx;
        while end < choices.len() && priorities[end] == priority {
            end += 1;
        }
        let percents: Vec<Option<f64>> = choices[idx..end]
            .iter()
            .map(|choice| {
                quotas
                    .fresh_for(choice.upstream)
                    .and_then(|snapshot| snapshot.remaining_percent)
            })
            .collect();
        let order = crate::gateway::quota_alert::weighted_order_by_percent(&percents);
        let group: Vec<Choice> = choices[idx..end]
            .iter()
            .map(|choice| Choice {
                upstream: choice.upstream,
                model: choice.model.clone(),
            })
            .collect();
        for (slot, source) in order.into_iter().enumerate() {
            choices[idx + slot] = Choice {
                upstream: group[source].upstream,
                model: group[source].model.clone(),
            };
        }
        idx = end;
    }
}

/// 显式路由只包含列出的每一跳。某一跳的模型可以和公开模型名不同，供应商即使没扫描到公开 ID 也会尝试。
fn explicit_route<'a>(cfg: &'a GatewayEngineConfig, model: &str) -> Option<(RouteStrategy, Vec<Choice<'a>>)> {
    let route = cfg
        .model_routes
        .iter()
        .find(|route| route.public_model == model)?;
    let chain = route
        .hop_list()
        .into_iter()
        .filter_map(|hop| {
            let upstream = cfg
                .upstreams
                .iter()
                .find(|upstream| upstream.name == hop.upstream && upstream.enabled)?;
            Some(Choice {
                upstream,
                model: hop.model,
            })
        })
        .collect::<Vec<_>>();
    if chain.is_empty() {
        None
    } else {
        Some((route.strategy, chain))
    }
}

/// 请求日志环形缓冲
pub struct RequestLog {
    cap: usize,
    seq: AtomicU64,
    inner: RwLock<std::collections::VecDeque<LogEntry>>,
}

#[derive(Clone, serde::Serialize)]
pub struct LogEntry {
    pub id: u64,
    pub ts_ms: u64,
    pub model: String,
    pub path: String,
    pub upstream: String,
    pub status: Option<u16>,
    pub latency_ms: u64,
    pub failover_from: Option<String>,
    pub error: Option<String>,
}

impl RequestLog {
    pub fn new(cap: usize) -> Self {
        Self {
            cap,
            seq: AtomicU64::new(1),
            inner: RwLock::new(std::collections::VecDeque::with_capacity(cap)),
        }
    }

    pub fn push(&self, mut e: LogEntry) {
        e.id = self.seq.fetch_add(1, Ordering::Relaxed);
        e.ts_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);
        let mut q = self.inner.write().unwrap();
        if q.len() >= self.cap {
            q.pop_front();
        }
        q.push_back(e);
    }

    pub fn recent(&self, n: usize) -> Vec<LogEntry> {
        let q = self.inner.read().unwrap();
        q.iter().rev().take(n).cloned().collect()
    }
}

#[cfg(test)]
mod tests {
    use super::{select, Health};
    use crate::gateway::config::{GatewayEngineConfig, RouteStrategy};
    use crate::gateway::quota::{QuotaCache, QuotaSnapshot};
    use std::time::Duration;

    fn sample() -> GatewayEngineConfig {
        serde_yaml::from_str(
            "listen: 127.0.0.1:0\ndb_path: ':memory:'\nadmin_token: test\nupstreams:\n- {name: primary, base_url: 'https://a.example', api_key: key, models: ['glm-4.6', 'only-primary', 'glm-*'], priority: 5}\n- {name: backup, base_url: 'https://b.example', api_key: key, models: ['glm-4.6', 'only-backup'], priority: 1}\n- {name: backup2, base_url: 'https://c.example', api_key: key, models: ['glm-4.6'], priority: 1}\n",
        )
        .unwrap()
    }

    /// 给某个上游注入一份新鲜额度缓存（cache_key 与 plan_for 对齐）。
    fn seed_quota(cache: &QuotaCache, config: &GatewayEngineConfig, name: &str, percent: f64) {
        let upstream = config
            .upstreams
            .iter()
            .find(|upstream| upstream.name == name)
            .unwrap();
        let plan = crate::gateway::quota::plan_for(upstream);
        cache.insert_test(
            &plan.cache_key,
            QuotaSnapshot {
                total: Some(100.0),
                used: Some(100.0 - percent),
                remaining: Some(percent),
                remaining_percent: Some(percent),
                ..Default::default()
            },
        );
    }

    fn names(picked: Vec<super::Choice<'_>>) -> Vec<&str> {
        picked
            .iter()
            .map(|item| item.upstream.name.as_str())
            .collect()
    }

    #[test]
    fn first_listed_provider_is_default_and_wildcards_do_not_match() {
        let config = sample();
        let health = Health::default();
        let shared = select(&config, &health, "glm-4.6", &QuotaCache::new());
        assert_eq!(
            shared
                .iter()
                .map(|item| item.upstream.name.as_str())
                .collect::<Vec<_>>(),
            vec!["primary", "backup", "backup2"]
        );
        assert!(shared.iter().all(|item| item.model == "glm-4.6"));
        assert_eq!(
            select(&config, &health, "only-backup", &QuotaCache::new())[0]
                .upstream
                .name,
            "backup"
        );
        assert!(select(&config, &health, "glm-4.5", &QuotaCache::new()).is_empty());
        assert!(select(&config, &health, "only-missing", &QuotaCache::new()).is_empty());

        health.record_failure("primary", Duration::from_secs(30));
        health.record_failure("primary", Duration::from_secs(30));
        let during_cooldown = select(&config, &health, "glm-4.6", &QuotaCache::new());
        assert_eq!(during_cooldown[0].upstream.name, "backup");
        assert_eq!(during_cooldown[1].upstream.name, "backup2");
        assert_eq!(during_cooldown[2].upstream.name, "primary");
        assert_eq!(during_cooldown[0].model, "glm-4.6");
    }

    #[test]
    fn quota_aware_routing_prefers_richer_remaining_within_same_priority() {
        let config = sample();
        let health = Health::default();
        let cache = QuotaCache::new();
        // backup / backup2 同 priority=1：backup 余量 10%，backup2 余量 80%。
        seed_quota(&cache, &config, "backup", 10.0);
        seed_quota(&cache, &config, "backup2", 80.0);
        let picked = select(&config, &health, "glm-4.6", &cache);
        assert_eq!(
            picked
                .iter()
                .map(|item| item.upstream.name.as_str())
                .collect::<Vec<_>>(),
            // 默认供应商 primary 排最前（默认优先信号），其后是 priority=1 分组，
            // 分组内部按余量降序（backup2 80% 在 backup 10% 前）。
            vec!["primary", "backup2", "backup"]
        );
    }

    #[test]
    fn quota_aware_routing_without_data_keeps_original_order() {
        let config = sample();
        let health = Health::default();
        let cache = QuotaCache::new();
        let picked = select(&config, &health, "glm-4.6", &cache);
        // 无额度数据：不改变默认顺序（先出现的供应商是默认）。
        assert_eq!(names(picked), vec!["primary", "backup", "backup2"]);
    }

    #[test]
    fn quota_depleted_hold_removes_the_upstream_until_reset() {
        let config = sample();
        let health = Health::default();
        let cache = QuotaCache::new();
        // 巡检发现 backup 额度耗尽：Health::hold 摘出选路。
        health.hold("backup", Duration::from_secs(600), 429);
        let picked = select(&config, &health, "glm-4.6", &cache);
        assert_eq!(names(picked), vec!["primary", "backup2", "backup"]);
        // 精确解冻到期：record_success 恢复后回到正常候选（backup 重新可选）。
        health.record_success("backup", 12);
        let picked = select(&config, &health, "glm-4.6", &cache);
        assert_eq!(
            picked
                .iter()
                .map(|item| item.upstream.name.as_str())
                .collect::<Vec<_>>(),
            vec!["primary", "backup", "backup2"]
        );
    }

    fn labels<'a>(picked: &'a [super::Choice<'a>]) -> Vec<(&'a str, &'a str)> {
        picked
            .iter()
            .map(|item| (item.upstream.name.as_str(), item.model.as_str()))
            .collect()
    }

    #[test]
    fn explicit_route_uses_each_hop_provider_and_model() {
        let mut config = sample();
        config.model_routes.push(crate::gateway::config::ModelRoute::chain(
            "glm-4.6",
            &[("backup", "glm-real"), ("primary", "glm-4.6")],
            RouteStrategy::Failover,
        ));
        let health = Health::default();
        assert_eq!(
            labels(&select(&config, &health, "glm-4.6", &QuotaCache::new())),
            vec![("backup", "glm-real"), ("primary", "glm-4.6")]
        );
        config.upstreams[1].models.retain(|id| id != "glm-4.6");
        assert_eq!(
            labels(&select(&config, &health, "glm-4.6", &QuotaCache::new())),
            vec![("backup", "glm-real"), ("primary", "glm-4.6")]
        );

        config.model_routes[0] = crate::gateway::config::ModelRoute::chain(
            "glm-4.6",
            &[("primary", "glm-4.6"), ("backup", "glm-real")],
            RouteStrategy::RoundRobin,
        );
        let spinning = Health::default();
        assert_eq!(
            labels(&select(&config, &spinning, "glm-4.6", &QuotaCache::new())),
            vec![("primary", "glm-4.6"), ("backup", "glm-real")]
        );
        assert_eq!(
            labels(&select(&config, &spinning, "glm-4.6", &QuotaCache::new())),
            vec![("backup", "glm-real"), ("primary", "glm-4.6")]
        );
        spinning.record_failure("backup", Duration::from_secs(30));
        spinning.record_failure("backup", Duration::from_secs(30));
        assert_eq!(
            labels(&select(&config, &spinning, "glm-4.6", &QuotaCache::new())),
            vec![("primary", "glm-4.6"), ("backup", "glm-real")]
        );
        assert_eq!(
            labels(&select(&config, &spinning, "glm-4.6", &QuotaCache::new())),
            vec![("primary", "glm-4.6"), ("backup", "glm-real")]
        );
    }

    #[test]
    fn hold_stops_immediately_and_keeps_the_route() {
        let config = sample();
        let health = Health::default();
        health.hold("primary", Duration::from_secs(60), 403);
        assert_eq!(health.active_hold("primary"), Some(403));
        health.record_failure("primary", Duration::from_millis(1));
        assert_eq!(health.active_hold("primary"), Some(403));
        assert_eq!(
            select(&config, &health, "glm-4.6", &QuotaCache::new())
                .iter()
                .map(|item| item.upstream.name.as_str())
                .collect::<Vec<_>>(),
            vec!["backup", "backup2", "primary"]
        );

        health.hold("backup", Duration::ZERO, 429);
        assert_eq!(health.active_hold("backup"), None);
        health.record_success("primary", 5);
        assert_eq!(health.active_hold("primary"), None);
    }
}
