#![allow(unused_imports)]
use std::{
    cmp::Reverse,
    collections::{BTreeMap, HashMap, HashSet},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::{Duration, Instant},
};

use arc_swap::ArcSwap;
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use futures::StreamExt;
use serde::Serialize;
use serde_json::{json, Value};
use tokio::sync::{mpsc, watch};

use crate::llm::{
    error::{is_network_connect_text, is_quota_billing_text, is_router_error_text, transport_message, LlmError},
    oauth::{OpenAiOAuthEndpoints, OpenAiOAuthManager},
    protocol::{build_upstream_payload_with_format, SseDecoder},
    store::{is_vendor_auth_rejected_text, AutoModelHealthSnapshot, LlmStore},
    transport::{
        is_cancelled, is_retryable_http_body, llm_max_retries, llm_stream_retries, llm_timeout,
        parse_retry_after_secs, probe_gateway_reachable, retry_backoff_delay_with_jitter,
        send_for_stream_with_timeouts, sleep_with_cancel, stream_stall_timeout,
        streaming_http_client, wait_cancel, HEADER_TIMEOUT, MAX_HEADER_STALL_RETRIES,
    },
    types::{
        CallLogEntry, CompletionRequest, CompletionResponse, FallbackPolicy, LlmMessage,
        LlmStreamEvent, ModelConfig, ModelGroupConfig, ModelRoute, Protocol, ProviderConfig,
        ResponseFormat,
    },
    vendor::Vendor,
};

use super::*;

impl ApiLlmClient {
    pub(super) fn first_enabled_route_sync(&self) -> Option<ModelRoute> {
        if let Some(ref store) = self.store {
            if let Ok(routes) = store.list_enabled_routes() {
                if let Some(route) = routes.into_iter().next() {
                    return Some(route);
                }
            }
        }
        if let Some(route) = self
            .memory_routes
            .load()
            .iter()
            .min_by(|(a, _), (b, _)| a.cmp(b))
            .map(|(_, r)| r.clone())
        {
            return Some(route);
        }
        self.discovered_routes
            .load()
            .iter()
            .min_by(|(a, _), (b, _)| a.cmp(b))
            .map(|(_, r)| r.clone())
    }

    pub async fn resolve(&self, requested_model: &str) -> Result<ModelRoute, LlmError> {
        let default = self.default_model();
        let default_trimmed = default.trim();
        let req_trimmed = requested_model.trim();
        let is_default_lookup = req_trimmed.is_empty();
        let model_id = if is_default_lookup {
            default_trimmed
        } else {
            req_trimmed
        };
        if let Some(auto_spec) = parse_auto_model_spec(model_id) {
            let candidates = self
                .resolve_auto_candidates(&auto_spec, false, false)
                .await?;
            return candidates
                .into_iter()
                .next()
                .ok_or_else(|| LlmError::ModelNotFound(AUTO_MODEL_ID.into()));
        }
        if model_id.is_empty() {
            if let Some(route) = self.first_enabled_route_sync() {
                return Ok(route);
            }
            let never_scanned = self
                .discovered_at
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .is_none();
            if never_scanned {
                let scanned = self.scan_upstream_models(false).await;
                if let Some(route) = scanned
                    .iter()
                    .min_by(|(a, _), (b, _)| a.cmp(b))
                    .map(|(_, r)| r.clone())
                {
                    return Ok(route);
                }
            }
            return Err(LlmError::ModelNotFound("<default>".into()));
        }

        if let Some(ref store) = self.store {
            if let Some(route) = store.resolve_route(model_id)? {
                return Ok(route);
            }
        }
        if let Some(route) = self.memory_routes.load().get(model_id).cloned() {
            return Ok(route);
        }
        if let Some(route) = self.discovered_routes.load().get(model_id).cloned() {
            return Ok(route);
        }

        let never_scanned = self
            .discovered_at
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_none();
        if never_scanned {
            let scanned = self.scan_upstream_models(false).await;
            if let Some(route) = scanned.get(model_id).cloned() {
                return Ok(route);
            }
        }

        // If the caller asked for the default model (empty or equal to a stale configured default)
        // and another enabled API route exists, self-heal to the first enabled route instead of
        // failing background tasks with `model not found`.
        if is_default_lookup || (!default_trimmed.is_empty() && model_id == default_trimmed) {
            if let Some(route) = self.first_enabled_route_sync() {
                return Ok(route);
            }
        }

        Err(LlmError::ModelNotFound(model_id.to_owned()))
    }

    pub(super) async fn resolve_candidates(&self, requested_model: &str) -> Result<Vec<ModelRoute>, LlmError> {
        let primary = self.resolve(requested_model).await?;
        let mut candidates = vec![primary];
        let mut seen_models: Vec<String> = vec![candidates[0].model_id.clone()];

        if let Some(raw) = first_env(&[
            "ASTMORA_NEXT_LLM_FALLBACK_MODELS",
            "ASTMORA_LLM_FALLBACK_MODELS",
        ]) {
            for part in raw.split(',').map(str::trim).filter(|s| !s.is_empty()) {
                if seen_models.iter().any(|m| m == part) {
                    continue;
                }
                if let Ok(route) = self.resolve(part).await {
                    seen_models.push(route.model_id.clone());
                    candidates.push(route);
                }
            }
        }

        // Include the configured system `default_model` (e.g. `glm-5.3`) as a cross-vendor
        // fallback when an agent overrides its model (e.g. `MiniMax-M4`) whose Token Plan
        // quota can exhaust independently of the default vendor on the same local router.
        let default_model = self.default_model();
        let default_trimmed = default_model.trim();
        if !default_trimmed.is_empty() && !seen_models.iter().any(|m| m == default_trimmed) {
            if let Ok(route) = self.resolve(default_trimmed).await {
                let primary_family = route_quota_billing_family(&candidates[0]);
                if route_quota_billing_family(&route) != primary_family {
                    seen_models.push(route.model_id.clone());
                    candidates.push(route);
                }
            }
        }

        let auto_failover = first_env(&[
            "ASTMORA_NEXT_LLM_AUTO_FAILOVER",
            "ASTMORA_LLM_AUTO_FAILOVER",
        ])
        .map(|v| {
            !matches!(
                v.to_ascii_lowercase().as_str(),
                "0" | "false" | "off" | "no" | "disabled"
            )
        })
        .unwrap_or(true);

        if auto_failover {
            let mut pool: Vec<ModelRoute> = Vec::new();
            if let Some(ref store) = self.store {
                if let Ok(routes) = store.list_enabled_routes() {
                    pool.extend(routes);
                }
            }
            pool.extend(self.memory_routes.load().values().cloned());

            let mut used_providers: Vec<String> =
                candidates.iter().map(|r| r.provider_id.clone()).collect();
            let mut used_bases: Vec<String> = candidates
                .iter()
                .map(|r| r.base_url.trim_end_matches('/').to_owned())
                .collect();

            let mut added = 0usize;
            for route in &pool {
                if added >= 2 {
                    break;
                }
                let base_norm = route.base_url.trim_end_matches('/').to_owned();
                if seen_models.iter().any(|m| m == &route.model_id)
                    || used_providers.iter().any(|p| p == &route.provider_id)
                    || used_bases.iter().any(|b| b == &base_norm)
                {
                    continue;
                }
                seen_models.push(route.model_id.clone());
                used_providers.push(route.provider_id.clone());
                used_bases.push(base_norm);
                candidates.push(route.clone());
                added += 1;
            }

            // Second pass: if no distinct-host provider was found, still allow cross-vendor
            // models behind the same local aggregator/router (different quota billing family)
            // so a single vendor's Token Plan exhaustion does not paralyze the session.
            if added == 0 {
                let mut used_families: Vec<String> =
                    candidates.iter().map(route_quota_billing_family).collect();
                for route in pool {
                    if added >= 2 {
                        break;
                    }
                    let family = route_quota_billing_family(&route);
                    if seen_models.iter().any(|m| m == &route.model_id)
                        || used_families.iter().any(|f| f == &family)
                    {
                        continue;
                    }
                    seen_models.push(route.model_id.clone());
                    used_families.push(family);
                    candidates.push(route);
                    added += 1;
                }
            }
        }

        Ok(candidates)
    }

    /// Resolve an ordered, health-aware candidate list for `model = "auto"` (or
    /// `"auto:<source>:<tier>"`).
    ///
    /// Ranking order (lower tuple wins):
    /// 1. Live health bucket: `0` healthy, `1` provider circuit open, `2` quota-exhausted (1h)
    ///    or same exhausted billing family (last resort only).
    /// 2. Tier match distance to target `AutoModelTier` (`fast` / `balanced` / `strong`),
    ///    typically supplied by System One / JEV pre-flight classification.
    /// 3. Channel preference: `astmora-official` (`0`) ahead of custom/third-party channels (`1`).
    /// 4. Member of an enabled capability group / configured default tie-break.
    ///
    /// After ranking, distinct quota-billing families are interleaved so an unexpected 429/502
    /// immediately fails over to another vendor instead of retrying siblings on the same quota.
    pub(super) async fn resolve_auto_candidates(
        &self,
        spec: &AutoModelSpec,
        requires_vision: bool,
        requires_tools: bool,
    ) -> Result<Vec<ModelRoute>, LlmError> {
        let mut pool: Vec<ModelRoute> = Vec::new();
        let mut seen_ids: HashSet<String> = HashSet::new();

        fn push_unique(
            pool: &mut Vec<ModelRoute>,
            seen_ids: &mut HashSet<String>,
            route: ModelRoute,
        ) {
            if is_auto_chat_eligible_model(&route.model_id)
                && seen_ids.insert(route.model_id.clone())
            {
                pool.push(route);
            }
        }

        if let Some(ref store) = self.store {
            if let Ok(routes) = store.list_enabled_routes() {
                for r in routes {
                    push_unique(&mut pool, &mut seen_ids, r);
                }
            }
        }
        for r in self.memory_routes.load().values() {
            push_unique(&mut pool, &mut seen_ids, r.clone());
        }
        for r in self.discovered_routes.load().values() {
            push_unique(&mut pool, &mut seen_ids, r.clone());
        }

        if pool.is_empty() {
            let never_scanned = self
                .discovered_at
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .is_none();
            if never_scanned {
                let scanned = self.scan_upstream_models(false).await;
                for r in scanned.into_values() {
                    push_unique(&mut pool, &mut seen_ids, r);
                }
            }
        }

        if pool.is_empty() {
            return Err(LlmError::ModelNotFound(AUTO_MODEL_ID.into()));
        }

        let groups: Vec<ModelGroupConfig> = self
            .store
            .as_ref()
            .and_then(|s| s.list_model_groups().ok())
            .unwrap_or_default();

        // Capability filtering (fail-open only if zero routes survive vision filter).
        let capable: Vec<ModelRoute> = pool
            .iter()
            .filter(|r| {
                let gid = find_group_of_model(&groups, &r.model_id)
                    .map(|g| g.id.as_str())
                    .unwrap_or("");
                route_supports_request(&groups, gid, &r.model_id, requires_vision, requires_tools)
            })
            .cloned()
            .collect();
        let mut filtered = if capable.is_empty() { pool } else { capable };

        let quota_exhausted = self.quota_exhausted_models_1h();
        let db_health = self
            .store
            .as_ref()
            .and_then(|s| s.auto_model_health_snapshot().ok())
            .unwrap_or_else(AutoModelHealthSnapshot::default);
        let (mem_hard_failed, mem_failed_families, mem_verified_ok) = self.auto_memory_health_snapshot();
        let (cooldown_models, cooldown_families) = self.active_cooldown_snapshot();

        let mut hard_failed_models: HashSet<String> = quota_exhausted.clone();
        hard_failed_models.extend(db_health.hard_failed_1h);
        hard_failed_models.extend(mem_hard_failed);
        hard_failed_models.extend(cooldown_models);

        let mut failed_families: HashSet<String> = filtered
            .iter()
            .filter(|r| {
                hard_failed_models.contains(&r.model_id)
                    && (db_health.vendor_auth_failed_1h.contains(&r.model_id)
                        || quota_exhausted.contains(&r.model_id))
            })
            .map(route_quota_billing_family)
            .collect();
        failed_families.extend(mem_failed_families);
        failed_families.extend(cooldown_families);

        let fallback_hints: HashSet<String> = first_env(&[
            "ASTMORA_NEXT_LLM_FALLBACK_MODELS",
            "ASTMORA_LLM_FALLBACK_MODELS",
        ])
        .map(|raw| {
            raw.split(',')
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();

        let default_model = self.default_model();
        let default_trimmed = default_model.trim();
        let target_tier = if requires_vision && spec.tier == AutoModelTier::Fast {
            AutoModelTier::Balanced
        } else {
            spec.tier
        };

        filtered.sort_by(|a, b| {
            let score = |r: &ModelRoute| {
                let fam = route_quota_billing_family(r);
                let is_failed = hard_failed_models.contains(&r.model_id)
                    || failed_families.contains(&fam);
                let health_bucket: u8 = if is_failed {
                    2
                } else if self.check_circuit(&r.provider_id).is_err() {
                    1
                } else {
                    0
                };
                let tier_dist = infer_route_model_tier(r, &groups).distance(target_tier);
                let verified_ok = !is_failed
                    && (mem_verified_ok.contains(&r.model_id)
                        || db_health.verified_ok_7d.contains_key(&r.model_id));
                let verified_rank: u8 = if verified_ok { 0 } else { 1 };
                let verified_hits: i64 = if verified_ok {
                    db_health
                        .verified_ok_7d
                        .get(&r.model_id)
                        .copied()
                        .unwrap_or(1)
                } else {
                    0
                };
                let official_rank: u8 = if is_official_provider_id(&r.provider_id) {
                    0
                } else {
                    1
                };
                let group_rank: u8 = if find_group_of_model(&groups, &r.model_id).is_some() {
                    0
                } else {
                    1
                };
                let default_rank: u8 = if (!default_trimmed.is_empty()
                    && r.model_id == default_trimmed)
                    || fallback_hints.contains(&r.model_id)
                {
                    0
                } else {
                    1
                };
                (
                    health_bucket,
                    tier_dist,
                    verified_rank,
                    Reverse(verified_hits),
                    official_rank,
                    group_rank,
                    default_rank,
                    Reverse(r.model_id.to_ascii_lowercase()),
                )
            };
            score(a).cmp(&score(b))
        });

        // Interleave distinct billing families first so a 429/401/404/502 immediately jumps
        // across vendors (e.g. minimax -> deepseek -> openai -> anthropic -> google -> glm),
        // then pad with at most 2 routes per billing family so one broken vendor cannot monopolize.
        const MAX_AUTO_CANDIDATES: usize = 12;
        const MAX_PER_FAMILY: usize = 2;
        let mut ordered: Vec<ModelRoute> = Vec::with_capacity(filtered.len().min(MAX_AUTO_CANDIDATES));
        let mut used_models: HashSet<String> = HashSet::new();
        let mut family_counts: HashMap<String, usize> = HashMap::new();

        for r in &filtered {
            if ordered.len() >= MAX_AUTO_CANDIDATES {
                break;
            }
            let fam = route_quota_billing_family(r);
            if !family_counts.contains_key(&fam) && used_models.insert(r.model_id.clone()) {
                family_counts.insert(fam, 1);
                ordered.push(r.clone());
            }
        }
        for r in filtered {
            if ordered.len() >= MAX_AUTO_CANDIDATES {
                break;
            }
            let fam = route_quota_billing_family(&r);
            let cnt = family_counts.get(&fam).copied().unwrap_or(0);
            if cnt < MAX_PER_FAMILY && used_models.insert(r.model_id.clone()) {
                family_counts.insert(fam, cnt + 1);
                ordered.push(r);
            }
        }

        Ok(ordered)
    }

    pub(super) fn auto_memory_health_snapshot(&self) -> (HashSet<String>, HashSet<String>, HashSet<String>) {
        let now = Instant::now();
        let failed_models = {
            let mut map = self
                .auto_hard_failed
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            map.retain(|_, ts| now.saturating_duration_since(*ts) < AUTO_MODEL_HARD_FAILURE_TTL);
            map.keys().cloned().collect()
        };
        let failed_families = {
            let mut map = self
                .auto_failed_families
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            map.retain(|_, ts| now.saturating_duration_since(*ts) < AUTO_MODEL_HARD_FAILURE_TTL);
            map.keys().cloned().collect()
        };
        let verified_ok = self
            .auto_verified_ok
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        (failed_models, failed_families, verified_ok)
    }

    pub(super) fn record_auto_model_hard_failure(
        &self,
        model_id: &str,
        billing_family: &str,
        poison_family: bool,
    ) {
        let now = Instant::now();
        self.auto_hard_failed
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(model_id.to_owned(), now);
        self.auto_verified_ok
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(model_id);
        if poison_family {
            self.auto_failed_families
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(billing_family.to_owned(), now);
        }
    }

    pub(super) fn active_cooldown_snapshot(&self) -> (HashSet<String>, HashSet<String>) {
        let now = Instant::now();
        let models = {
            let mut map = self
                .model_cooldowns
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            map.retain(|_, exp| *exp > now);
            map.keys().cloned().collect()
        };
        let families = {
            let mut map = self
                .family_cooldowns
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            map.retain(|_, exp| *exp > now);
            map.keys().cloned().collect()
        };
        (models, families)
    }

    pub(super) fn record_model_cooldown(
        &self,
        model_id: &str,
        billing_family: &str,
        duration: Duration,
        include_family: bool,
    ) {
        let expires_at = Instant::now() + duration;
        self.model_cooldowns
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(model_id.to_owned(), expires_at);
        if include_family {
            self.family_cooldowns
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(billing_family.to_owned(), expires_at);
        }
    }

    pub(super) fn record_transient_upstream_cooldown(&self, model_id: &str, billing_family: &str) -> Duration {
        let strikes = {
            let mut map = self
                .model_upstream_strikes
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            let entry = map.entry(model_id.to_owned()).or_insert(0);
            *entry = entry.saturating_add(1).min(8);
            *entry
        };
        let secs = 30u64
            .saturating_mul(1u64 << strikes.saturating_sub(1).min(4))
            .min(300);
        let dur = Duration::from_secs(secs);
        self.record_model_cooldown(model_id, billing_family, dur, false);
        dur
    }

    pub(super) fn record_auto_model_success(&self, model_id: &str, billing_family: &str) {
        self.auto_hard_failed
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(model_id);
        self.auto_failed_families
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(billing_family);
        self.model_cooldowns
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(model_id);
        self.model_upstream_strikes
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(model_id);
        self.family_cooldowns
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(billing_family);
        self.auto_verified_ok
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(model_id.to_owned());
    }

    /// Task #81: ordered failover plan for `requested_model` under capability
    /// groups. Returns candidate routes plus per-candidate group attribution.
    ///
    /// Ordering (same-group-first):
    /// 1. If `requested_model` is `"auto"` (or `"auto:<source>:<tier>"`), resolves
    ///    healthy candidates via [`Self::resolve_auto_candidates`].
    /// 2. Otherwise: the primary route itself, followed by remaining members of the
    ///    primary's capability group, optional chained fallback group, or legacy fallbacks.
    pub(super) async fn resolve_grouped_candidates(
        &self,
        requested_model: &str,
        req: &CompletionRequest,
    ) -> Result<GroupedCandidatePlan, LlmError> {
        let requires_vision = req.messages.iter().any(|m| !m.images.is_empty());
        let requires_tools = !req.tools.is_empty();

        let effective_lookup = if requested_model.trim().is_empty() {
            self.default_model()
        } else {
            requested_model.trim().to_owned()
        };
        if let Some(auto_spec) = parse_auto_model_spec(&effective_lookup) {
            let candidates = self
                .resolve_auto_candidates(&auto_spec, requires_vision, requires_tools)
                .await?;
            let groups: Vec<ModelGroupConfig> = self
                .store
                .as_ref()
                .and_then(|s| s.list_model_groups().ok())
                .unwrap_or_default();
            let mut group_of: HashMap<String, String> = HashMap::new();
            for c in &candidates {
                if let Some(g) = find_group_of_model(&groups, &c.model_id) {
                    group_of.insert(c.model_id.clone(), g.id.clone());
                }
            }
            let primary_group_id = candidates
                .first()
                .and_then(|c| group_of.get(&c.model_id).cloned());
            let source_tag = if auto_spec.source == "systemone" {
                "jev"
            } else {
                auto_spec.source.as_str()
            };
            let reason = format!("auto:{source_tag}:{}", auto_spec.tier.as_str());
            return Ok(GroupedCandidatePlan {
                candidates,
                group_of,
                primary_group_id,
                auto_route_reason: Some(reason),
            });
        }

        let primary = self.resolve(requested_model).await?;
        let groups: Vec<ModelGroupConfig> = self
            .store
            .as_ref()
            .and_then(|s| s.list_model_groups().ok())
            .unwrap_or_default();
        let primary_group = find_group_of_model(&groups, &primary.model_id);

        // Un-grouped primary: preserve legacy ordering & zero group semantics.
        let Some(group) = primary_group else {
            let legacy = self.resolve_candidates(requested_model).await?;
            return Ok(GroupedCandidatePlan {
                candidates: legacy,
                group_of: HashMap::new(),
                primary_group_id: None,
                auto_route_reason: None,
            });
        };

        let mut candidates: Vec<ModelRoute> = vec![primary.clone()];
        let mut group_of: HashMap<String, String> = HashMap::new();
        group_of.insert(primary.model_id.clone(), group.id.clone());
        let mut seen_models: Vec<String> = vec![primary.model_id.clone()];

        // Step 1: in-group members (same-group-first), capability-guarded.
        for member in &group.members {
            if member == &primary.model_id
                || seen_models.iter().any(|m| m == member)
                || !route_supports_request(
                    &groups,
                    &group.id,
                    member,
                    requires_vision,
                    requires_tools,
                )
            {
                continue;
            }
            if let Ok(route) = self.resolve(member).await {
                seen_models.push(route.model_id.clone());
                group_of.insert(route.model_id.clone(), group.id.clone());
                candidates.push(route);
            }
        }

        // Step 2: opted-in escalation beyond the group.
        match group.fallback_policy {
            FallbackPolicy::SameGroupOnly => {}
            FallbackPolicy::FallbackGroup => {
                if !group.fallback_group.trim().is_empty() {
                    if let Some(chained) = groups
                        .iter()
                        .find(|g| g.enabled && g.id == group.fallback_group.trim())
                    {
                        for member in &chained.members {
                            if seen_models.iter().any(|m| m == member)
                                || !route_supports_request(
                                    &groups,
                                    &chained.id,
                                    member,
                                    requires_vision,
                                    requires_tools,
                                )
                            {
                                continue;
                            }
                            if let Ok(route) = self.resolve(member).await {
                                seen_models.push(route.model_id.clone());
                                group_of.insert(route.model_id.clone(), chained.id.clone());
                                candidates.push(route);
                            }
                        }
                    }
                }
            }
            FallbackPolicy::AllowCrossGroup => {
                // Legacy env fallback models, capability-guarded, as tail.
                if let Some(raw) = first_env(&[
                    "ASTMORA_NEXT_LLM_FALLBACK_MODELS",
                    "ASTMORA_LLM_FALLBACK_MODELS",
                ]) {
                    for part in raw.split(',').map(str::trim).filter(|s| !s.is_empty()) {
                        if seen_models.iter().any(|m| m == part)
                            || !route_supports_request(
                                &groups,
                                "",
                                part,
                                requires_vision,
                                requires_tools,
                            )
                        {
                            continue;
                        }
                        if let Ok(route) = self.resolve(part).await {
                            seen_models.push(route.model_id.clone());
                            candidates.push(route);
                        }
                    }
                }
            }
        }

        Ok(GroupedCandidatePlan {
            candidates,
            group_of,
            primary_group_id: Some(group.id.clone()),
            auto_route_reason: None,
        })
    }

    pub(super) fn check_circuit(&self, provider_id: &str) -> Result<(), LlmError> {
        if let Some(h) = self.health.load().get(provider_id) {
            if h.is_open() {
                let remaining = h.remaining_cooldown_secs();
                let retry_at = Utc::now() + chrono::Duration::seconds(remaining.max(1));
                return Err(LlmError::CircuitOpen(format!(
                    "{provider_id} (opened_at={}, remaining_cooldown_secs={remaining}, retry_after={}; wait and retry or fail over)",
                    h.opened_at.map(|t| t.to_rfc3339()).unwrap_or_default(),
                    retry_at.to_rfc3339()
                )));
            }
        }
        Ok(())
    }

    pub(super) fn mark_success(&self, provider_id: &str) {
        let id = provider_id.to_owned();
        self.health.rcu(|current| {
            let mut next = HashMap::clone(current);
            next.entry(id.clone()).or_default().record_success();
            next
        });
    }

    pub(super) fn mark_failure(&self, provider_id: &str) {
        let id = provider_id.to_owned();
        self.health.rcu(|current| {
            let mut next = HashMap::clone(current);
            next.entry(id.clone()).or_default().record_failure();
            next
        });
    }

    /// Record a transport failure in the provider circuit-breaker health map,
    /// EXCEPT network-class, upstream-router-class, and quota/billing-class
    /// failures. A gateway host being powered off (network-class), its backing
    /// upstreams being momentarily down (502 router_error / 503 overloaded —
    /// task #31), or the provider account being out of budget (MiniMax 2056
    /// Token Plan cap — task #62) are all infra/account outages, not
    /// model/provider defects: counting them lets one blip trip breakers for
    /// every agent routing through that provider.
    pub(super) fn mark_failure_excluding_network(&self, provider_id: &str, error: &LlmError) {
        if error.is_network_class() {
            tracing::warn!(
                provider_id = provider_id,
                error = %error,
                "network-class LLM failure; exempting provider circuit-breaker count"
            );
            return;
        }
        if error.is_upstream_class() {
            tracing::warn!(
                provider_id = provider_id,
                error = %error,
                "upstream-router-class LLM failure; exempting provider circuit-breaker count"
            );
            return;
        }
        if error.is_quota_billing_class() {
            // Task #62: quota/billing exhaustion (e.g. MiniMax 2056 Token Plan
            // cap) is an account-level condition. It MUST NOT open the
            // provider circuit breaker (③ 计费类错误不得并入网关健康统计):
            // the breaker semantics mean "this provider/gateway is unhealthy",
            // while quota exhaustion means "switch model or top up the plan".
            tracing::warn!(
                provider_id = provider_id,
                error = %error,
                "quota/billing-class LLM failure; exempting provider circuit-breaker count (switch to a backup model instead)"
            );
            return;
        }
        if is_official_provider_id(provider_id)
            && matches!(error, LlmError::UpstreamHttp(401 | 403 | 404, _))
        {
            // Multi-model router gateway (`astmora-official`): per-model 404
            // or per-upstream-vendor 401/403 must NOT trip the shared gateway
            // circuit breaker for unrelated healthy models on the same router.
            tracing::warn!(
                provider_id = provider_id,
                error = %error,
                "per-model/per-vendor HTTP 401/403/404 on official aggregator; exempting gateway circuit-breaker count"
            );
            return;
        }
        self.mark_failure(provider_id);
    }

    pub(super) fn log_call(&self, entry: CallLogEntry) {
        if let Some(ref tx) = self.log_tx {
            let _ = tx.try_send(entry);
        }
    }

    /// Task #81: `log_call` with failover observability stamped on
    /// (`requested_model` / `actual_model` / `capability_group` /
    /// `failover_reason`).
    pub(super) fn log_call_ctx(
        &self,
        mut entry: CallLogEntry,
        ctx: &FailoverLogContext,
        serving_model_id: &str,
    ) {
        ctx.apply(&mut entry, serving_model_id);
        self.log_call(entry);
    }

}
