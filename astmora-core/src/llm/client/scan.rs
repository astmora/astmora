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
    pub fn is_upstream_scan_fresh(&self) -> bool {
        self.discovered_at
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_some_and(|at| at.elapsed() < UPSTREAM_MODEL_SCAN_TTL)
    }

    pub fn is_upstream_scan_in_flight(&self) -> bool {
        self.scan_in_flight.load(Ordering::Acquire)
    }

    pub fn invalidate_upstream_scan(&self) {
        *self.discovered_at.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }

    pub(super) fn has_scannable_upstream_endpoints(&self) -> bool {
        if let Some(ref store) = self.store {
            if store
                .list_enabled_providers()
                .ok()
                .is_some_and(|list| list.iter().any(|ep| upstream_models_url(&ep.base_url).is_some()))
            {
                return true;
            }
        }
        self.memory_routes
            .load()
            .values()
            .any(|route| upstream_models_url(&route.base_url).is_some())
    }

    /// Trigger at most one non-blocking background `/models` refresh when the cache is cold or
    /// stale. Returns `true` when a new background scan task was spawned.
    pub fn spawn_background_upstream_scan(self: &Arc<Self>) -> bool {
        if self.is_upstream_scan_fresh() {
            return false;
        }
        if !self.has_scannable_upstream_endpoints() {
            *self.discovered_at.lock().unwrap_or_else(|e| e.into_inner()) = Some(Instant::now());
            return false;
        }
        if self
            .scan_in_flight
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return false;
        }
        let Ok(handle) = tokio::runtime::Handle::try_current() else {
            self.scan_in_flight.store(false, Ordering::Release);
            return false;
        };
        let client = Arc::clone(self);
        let guard = ScanInFlightGuard(Arc::clone(&self.scan_in_flight));
        handle.spawn(async move {
            let _guard = guard;
            let _ = client.scan_upstream_models(false).await;
        });
        true
    }

    /// Return the merged local + discovered model catalog without blocking caller HTTP responses
    /// on slow upstream `/models` probes unless `force_refresh` is explicitly requested.
    /// When the discovered cache is cold or expired, kicks off a deduplicated background refresh.
    pub async fn catalog_models_nonblocking(
        self: &Arc<Self>,
        force_refresh: bool,
    ) -> Vec<ModelConfig> {
        if force_refresh {
            return self.catalog_models(true).await;
        }
        if !self.is_upstream_scan_fresh() {
            let _ = self.spawn_background_upstream_scan();
        }
        self.assemble_catalog_models(&self.discovered_routes.load())
    }

    pub(super) fn assemble_catalog_models(
        &self,
        discovered: &HashMap<String, ModelRoute>,
    ) -> Vec<ModelConfig> {
        let mut by_id: BTreeMap<String, ModelConfig> = BTreeMap::new();

        if let Some(ref store) = self.store {
            if let Ok(db_models) = store.list_models() {
                for model in db_models.into_iter().filter(|m| m.enabled) {
                    by_id.entry(model.id.clone()).or_insert(model);
                }
            }
        }

        for route in self.memory_routes.load().values() {
            by_id
                .entry(route.model_id.clone())
                .or_insert_with(|| ModelConfig {
                    id: route.model_id.clone(),
                    provider_id: route.provider_id.clone(),
                    upstream_model: route.upstream_model.clone(),
                    protocol: route.protocol,
                    endpoint_path: route.endpoint_path.clone(),
                    context_tokens: route.context_tokens,
                    enabled: true,
                });
        }

        for route in discovered.values() {
            by_id
                .entry(route.model_id.clone())
                .or_insert_with(|| ModelConfig {
                    id: route.model_id.clone(),
                    provider_id: route.provider_id.clone(),
                    upstream_model: route.upstream_model.clone(),
                    protocol: route.protocol,
                    endpoint_path: route.endpoint_path.clone(),
                    context_tokens: route.context_tokens,
                    enabled: true,
                });
        }

        by_id.into_values().collect()
    }

    /// Scan `/models` across all enabled providers (persisted + in-memory) and cache results for 60s.
    pub async fn scan_upstream_models(&self, force: bool) -> HashMap<String, ModelRoute> {
        if !force {
            let fresh = self
                .discovered_at
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .is_some_and(|at| at.elapsed() < UPSTREAM_MODEL_SCAN_TTL);
            if fresh {
                return (**self.discovered_routes.load()).clone();
            }
        }

        let _guard = self.scan_lock.lock().await;
        if !force {
            let fresh = self
                .discovered_at
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .is_some_and(|at| at.elapsed() < UPSTREAM_MODEL_SCAN_TTL);
            if fresh {
                return (**self.discovered_routes.load()).clone();
            }
        }

        let mut endpoints: Vec<ProviderConfig> = Vec::new();
        if let Some(ref store) = self.store {
            match store.list_enabled_providers() {
                Ok(list) => endpoints.extend(list),
                Err(error) => {
                    tracing::debug!(%error, "failed to load providers for model scan");
                }
            }
        }
        for route in self.memory_routes.load().values() {
            endpoints.push(ProviderConfig {
                id: route.provider_id.clone(),
                vendor: if matches!(route.provider_id.as_str(), "env-default" | "responses-direct")
                {
                    String::new()
                } else {
                    route.vendor.as_str().to_owned()
                },
                base_url: route.base_url.clone(),
                api_key: route.api_key.clone(),
                default_protocol: route.protocol,
                extra_headers: route.extra_headers.clone(),
                enabled: true,
            });
        }

        let mut seen_urls = HashSet::new();
        let mut unique_endpoints = Vec::new();
        for ep in endpoints {
            // Compute-share proxy endpoints intentionally block `/v1/models` (POST-only proxy)
            // and populate their model list through the compute-share catalog; skip probing
            // `/models` so background scans do not spam `status=405` warnings every minute.
            if is_compute_share_proxy_endpoint(&ep) {
                continue;
            }
            let Some(models_url) = upstream_models_url(&ep.base_url) else {
                continue;
            };
            let dedup_key = format!("{}|{}", ep.id, models_url);
            if seen_urls.insert(dedup_key) {
                unique_endpoints.push((ep, models_url));
            }
        }

        let http = self.http.clone();
        let tasks = unique_endpoints.into_iter().map(|(ep, url)| {
            let client = http.clone();
            async move {
                let mut ep_for_http = ep.clone();
                let mut used_oauth = false;
                if ep_for_http.api_key.trim().is_empty() {
                    if let Ok(Some(token)) = self
                        .resolve_provider_oauth_token(&ep.id, &ep.base_url, false)
                        .await
                    {
                        ep_for_http.api_key = token;
                        used_oauth = true;
                    }
                }
                let mut res = fetch_upstream_model_ids(&client, &url, &ep_for_http).await;
                if matches!(res, Err(401)) && used_oauth {
                    if let Ok(Some(fresh)) = self
                        .resolve_provider_oauth_token(&ep.id, &ep.base_url, true)
                        .await
                    {
                        ep_for_http.api_key = fresh;
                        res = fetch_upstream_model_ids(&client, &url, &ep_for_http).await;
                    }
                }
                let ids = match res {
                    Ok(ids) => ids,
                    Err(code) => {
                        tracing::warn!(
                            provider_id = %ep.id,
                            url = %url,
                            status = code,
                            "upstream /models scan returned non-success status"
                        );
                        Vec::new()
                    }
                };
                (ep, ids)
            }
        });
        let results = futures::future::join_all(tasks).await;

        let mut next: HashMap<String, ModelRoute> = HashMap::new();
        for (ep, ids) in results {
            for model_id in ids {
                if next.contains_key(&model_id) {
                    continue;
                }
                let vendor = Vendor::resolve(&ep.vendor, &ep.id, &ep.base_url, &model_id);
                let context_tokens = vendor.default_context_tokens(&model_id);
                next.insert(
                    model_id.clone(),
                    ModelRoute {
                        model_id: model_id.clone(),
                        provider_id: ep.id.clone(),
                        vendor,
                        protocol: ep.default_protocol,
                        upstream_model: model_id,
                        base_url: ep.base_url.clone(),
                        endpoint_path: None,
                        api_key: ep.api_key.clone(),
                        extra_headers: ep.extra_headers.clone(),
                        context_tokens,
                        strict_protocol: false,
                    },
                );
            }
        }

        let previous = self.discovered_routes.load();
        let publish = if next.is_empty() && !previous.is_empty() && !force {
            (**previous).clone()
        } else {
            next
        };
        self.discovered_routes.store(Arc::new(publish.clone()));
        *self.discovered_at.lock().unwrap_or_else(|e| e.into_inner()) = Some(Instant::now());
        publish
    }

    /// Snapshot of distinct gateway base URLs currently routable by this
    /// client (in-memory routes + persisted providers). Used by hub health
    /// sensors to proactively probe TCP reachability so gateway outages
    /// surface as L2 alerts BEFORE they cascade into Triad 240s step
    /// timeouts and circuit breakers.
    pub fn gateway_url_snapshot(&self) -> Vec<String> {
        let mut urls: Vec<String> = Vec::new();
        let mut seen: HashSet<String> = HashSet::new();
        for route in self.memory_routes.load().values() {
            let normalized = route.base_url.trim_end_matches('/').to_owned();
            if !normalized.is_empty() && seen.insert(normalized.clone()) {
                urls.push(normalized);
            }
        }
        if let Some(ref store) = self.store {
            if let Ok(providers) = store.list_enabled_providers() {
                for provider in providers {
                    let normalized = provider.base_url.trim_end_matches('/').to_owned();
                    if !normalized.is_empty() && seen.insert(normalized.clone()) {
                        urls.push(normalized);
                    }
                }
            }
        }
        urls
    }

    /// Scan `/models` for a single provider configuration (saved or unsaved draft) and return
    /// detailed diagnostic feedback including latency, HTTP status, and discovered model IDs.
    pub async fn scan_provider_models(&self, provider: &ProviderConfig) -> ProviderScanReport {
        let Some(models_url) = upstream_models_url(&provider.base_url) else {
            return ProviderScanReport {
                ok: false,
                url: provider.base_url.trim().to_owned(),
                status_code: None,
                latency_ms: 0,
                discovered_count: 0,
                model_ids: Vec::new(),
                error: Some("无效的 Base URL（需要以 http:// 或 https:// 开头）".to_owned()),
            };
        };

        let started = Instant::now();
        let mut effective_provider = provider.clone();
        let mut used_oauth = false;
        if effective_provider.api_key.trim().is_empty() {
            match self
                .resolve_provider_oauth_token(&provider.id, &provider.base_url, false)
                .await
            {
                Ok(Some(token)) => {
                    effective_provider.api_key = token;
                    used_oauth = true;
                }
                Ok(None) => {}
                Err(err) => {
                    return ProviderScanReport {
                        ok: false,
                        url: models_url,
                        status_code: None,
                        latency_ms: started.elapsed().as_millis() as u64,
                        discovered_count: 0,
                        model_ids: Vec::new(),
                        error: Some(err.to_string()),
                    };
                }
            }
        }

        let mut resp = match apply_provider_auth_and_headers(
            self.http
                .get(&models_url)
                .header("Accept", "application/json")
                .timeout(PROVIDER_PROBE_SCAN_TIMEOUT),
            &effective_provider,
        )
        .send()
        .await
        {
            Ok(resp) => resp,
            Err(err) => {
                return ProviderScanReport {
                    ok: false,
                    url: models_url,
                    status_code: None,
                    latency_ms: started.elapsed().as_millis() as u64,
                    discovered_count: 0,
                    model_ids: Vec::new(),
                    error: Some(transport_message(&err)),
                };
            }
        };

        if resp.status().as_u16() == 401 && used_oauth {
            if let Ok(Some(fresh_token)) = self
                .resolve_provider_oauth_token(&provider.id, &provider.base_url, true)
                .await
            {
                effective_provider.api_key = fresh_token;
                if let Ok(retry_resp) = apply_provider_auth_and_headers(
                    self.http
                        .get(&models_url)
                        .header("Accept", "application/json")
                        .timeout(PROVIDER_PROBE_SCAN_TIMEOUT),
                    &effective_provider,
                )
                .send()
                .await
                {
                    resp = retry_resp;
                }
            }
        }

        let code = resp.status().as_u16();
        let latency_ms = started.elapsed().as_millis() as u64;
        if !resp.status().is_success() {
            let body_text = resp.text().await.unwrap_or_default();
            let detail = summarize_http_error_body(&body_text);
            return ProviderScanReport {
                ok: false,
                url: models_url,
                status_code: Some(code),
                latency_ms,
                discovered_count: 0,
                model_ids: Vec::new(),
                error: Some(if detail.is_empty() {
                    format!("HTTP {code}")
                } else {
                    format!("HTTP {code}: {detail}")
                }),
            };
        }

        let body_text = match resp.text().await {
            Ok(text) => text,
            Err(err) => {
                return ProviderScanReport {
                    ok: false,
                    url: models_url,
                    status_code: Some(code),
                    latency_ms: started.elapsed().as_millis() as u64,
                    discovered_count: 0,
                    model_ids: Vec::new(),
                    error: Some(transport_message(&err)),
                };
            }
        };

        let body: Value = match serde_json::from_str(&body_text) {
            Ok(val) => val,
            Err(err) => {
                return ProviderScanReport {
                    ok: false,
                    url: models_url,
                    status_code: Some(code),
                    latency_ms: started.elapsed().as_millis() as u64,
                    discovered_count: 0,
                    model_ids: Vec::new(),
                    error: Some(format!("上游返回的不是有效 JSON: {err}")),
                };
            }
        };

        let model_ids = extract_upstream_model_ids(&body);
        ProviderScanReport {
            ok: true,
            url: models_url,
            status_code: Some(code),
            latency_ms: started.elapsed().as_millis() as u64,
            discovered_count: model_ids.len(),
            model_ids,
            error: None,
        }
    }

    /// Merge freshly scanned models for a specific saved provider into the in-memory discovered
    /// routes cache without wiping routes belonging to other providers.
    pub fn cache_provider_discovered_models(
        &self,
        provider: &ProviderConfig,
        model_ids: &[String],
    ) {
        self.discovered_routes.rcu(|current| {
            let mut next = HashMap::clone(current);
            next.retain(|_, route| route.provider_id != provider.id);
            for model_id in model_ids {
                if next.contains_key(model_id) {
                    continue;
                }
                let vendor =
                    Vendor::resolve(&provider.vendor, &provider.id, &provider.base_url, model_id);
                let context_tokens = vendor.default_context_tokens(model_id);
                next.insert(
                    model_id.clone(),
                    ModelRoute {
                        model_id: model_id.clone(),
                        provider_id: provider.id.clone(),
                        vendor,
                        protocol: provider.default_protocol,
                        upstream_model: model_id.clone(),
                        base_url: provider.base_url.clone(),
                        endpoint_path: None,
                        api_key: provider.api_key.clone(),
                        extra_headers: provider.extra_headers.clone(),
                        context_tokens,
                        strict_protocol: false,
                    },
                );
            }
            next
        });
        *self.discovered_at.lock().unwrap_or_else(|e| e.into_inner()) = Some(Instant::now());
    }

    /// Test a provider configuration end-to-end by sending a lightweight inference request using
    /// the configured protocol (`Responses` / `Chat Completions` / `Anthropic`). When `model` is
    /// omitted, first scans `/models` to auto-select a suitable chat model.
    pub async fn test_provider(
        &self,
        provider: &ProviderConfig,
        explicit_model: Option<&str>,
    ) -> ProviderTestReport {
        let trimmed_base = provider.base_url.trim();
        if trimmed_base.is_empty()
            || (!trimmed_base.starts_with("http://") && !trimmed_base.starts_with("https://"))
        {
            return ProviderTestReport {
                ok: false,
                protocol: provider.default_protocol,
                endpoint_url: trimmed_base.to_owned(),
                model: explicit_model
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToOwned::to_owned),
                status_code: None,
                latency_ms: 0,
                reply_preview: None,
                discovered_models: Vec::new(),
                error: Some("无效的 Base URL（需要以 http:// 或 https:// 开头）".to_owned()),
            };
        }

        let mut discovered_models = Vec::new();
        let target_model = match explicit_model.map(str::trim).filter(|s| !s.is_empty()) {
            Some(m) => m.to_owned(),
            None => {
                let scan = self.scan_provider_models(provider).await;
                if !scan.ok {
                    return ProviderTestReport {
                        ok: false,
                        protocol: provider.default_protocol,
                        endpoint_url: scan.url,
                        model: None,
                        status_code: scan.status_code,
                        latency_ms: scan.latency_ms,
                        reply_preview: None,
                        discovered_models: Vec::new(),
                        error: scan.error.map(|e| {
                            format!("自动获取测试模型失败（{e}），可手动填写测试模型后重试")
                        }),
                    };
                }
                discovered_models = scan.model_ids.clone();
                match pick_probe_model(&scan.model_ids) {
                    Some(m) => m,
                    None => {
                        return ProviderTestReport {
                            ok: false,
                            protocol: provider.default_protocol,
                            endpoint_url: scan.url,
                            model: None,
                            status_code: scan.status_code,
                            latency_ms: scan.latency_ms,
                            reply_preview: None,
                            discovered_models,
                            error: Some("上游未返回可用模型，请填写「测试模型」后重试".to_owned()),
                        };
                    }
                }
            }
        };

        let (base_url, endpoint_path) = split_endpoint_url(trimmed_base);
        let vendor = Vendor::resolve(&provider.vendor, &provider.id, &base_url, &target_model);
        let mut route = ModelRoute {
            model_id: target_model.clone(),
            provider_id: if provider.id.trim().is_empty() {
                "probe".to_owned()
            } else {
                provider.id.trim().to_owned()
            },
            vendor,
            protocol: provider.default_protocol,
            upstream_model: target_model.clone(),
            base_url,
            endpoint_path,
            api_key: provider.api_key.clone(),
            extra_headers: provider.extra_headers.clone(),
            context_tokens: vendor.default_context_tokens(&target_model),
            strict_protocol: true,
        };

        let mut used_oauth = false;
        if route.api_key.trim().is_empty() {
            match self
                .resolve_provider_oauth_token(&provider.id, &provider.base_url, false)
                .await
            {
                Ok(Some(token)) => {
                    route.api_key = token;
                    used_oauth = true;
                }
                Ok(None) => {}
                Err(err) => {
                    return ProviderTestReport {
                        ok: false,
                        protocol: provider.default_protocol,
                        endpoint_url: trimmed_base.to_owned(),
                        model: Some(target_model),
                        status_code: None,
                        latency_ms: 0,
                        reply_preview: None,
                        discovered_models,
                        error: Some(err.to_string()),
                    };
                }
            }
        }

        let req = CompletionRequest {
            model: target_model.clone(),
            messages: vec![LlmMessage::user("Reply with OK")],
            tools: Vec::new(),
            tool_choice: None,
            max_output_tokens: Some(16),
            temperature: None,
            reasoning_effort: None,
            agent_id: Some("provider-test".to_owned()),
            window_id: None,
        };
        let (protocol, mut payload) = build_upstream_payload_with_format(&route, &req, None);
        if used_oauth && protocol == Protocol::OpenAiResponses {
            sanitize_openai_oauth_responses_payload(&mut payload);
        }
        let url = route.url(protocol);
        let started = Instant::now();

        let mut response = match apply_route_auth_and_headers(
            self.http
                .post(&url)
                .header("Accept", "text/event-stream, application/json")
                .header("Content-Type", "application/json")
                .timeout(PROVIDER_TEST_TIMEOUT)
                .json(&payload),
            &route,
            protocol,
            None,
        )
        .send()
        .await
        {
            Ok(resp) => resp,
            Err(err) => {
                return ProviderTestReport {
                    ok: false,
                    protocol,
                    endpoint_url: url,
                    model: Some(target_model),
                    status_code: None,
                    latency_ms: started.elapsed().as_millis() as u64,
                    reply_preview: None,
                    discovered_models,
                    error: Some(transport_message(&err)),
                };
            }
        };

        if response.status().as_u16() == 401 && used_oauth {
            if let Ok(Some(fresh_token)) = self
                .resolve_provider_oauth_token(&provider.id, &provider.base_url, true)
                .await
            {
                route.api_key = fresh_token;
                if let Ok(retry_resp) = apply_route_auth_and_headers(
                    self.http
                        .post(&url)
                        .header("Accept", "text/event-stream, application/json")
                        .header("Content-Type", "application/json")
                        .timeout(PROVIDER_TEST_TIMEOUT)
                        .json(&payload),
                    &route,
                    protocol,
                    None,
                )
                .send()
                .await
                {
                    response = retry_resp;
                }
            }
        }

        let code = response.status().as_u16();
        if !response.status().is_success() {
            let body_text = response.text().await.unwrap_or_default();
            let detail = summarize_http_error_body(&body_text);
            return ProviderTestReport {
                ok: false,
                protocol,
                endpoint_url: url,
                model: Some(target_model),
                status_code: Some(code),
                latency_ms: started.elapsed().as_millis() as u64,
                reply_preview: None,
                discovered_models,
                error: Some(if detail.is_empty() {
                    format!("HTTP {code}")
                } else {
                    format!("HTTP {code}: {detail}")
                }),
            };
        }

        let is_json_response = response
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|ct| ct.to_ascii_lowercase().contains("application/json"));

        if is_json_response {
            let body_text = match response.text().await {
                Ok(text) => text,
                Err(err) => {
                    return ProviderTestReport {
                        ok: false,
                        protocol,
                        endpoint_url: url,
                        model: Some(target_model),
                        status_code: Some(code),
                        latency_ms: started.elapsed().as_millis() as u64,
                        reply_preview: None,
                        discovered_models,
                        error: Some(transport_message(&err)),
                    };
                }
            };
            let latency_ms = started.elapsed().as_millis() as u64;
            if let Ok(val) = serde_json::from_str::<Value>(&body_text) {
                if let Some(err_msg) = extract_json_error_message(&val) {
                    return ProviderTestReport {
                        ok: false,
                        protocol,
                        endpoint_url: url,
                        model: Some(target_model),
                        status_code: Some(code),
                        latency_ms,
                        reply_preview: None,
                        discovered_models,
                        error: Some(err_msg),
                    };
                }
                let preview = extract_json_reply_preview(&val);
                return ProviderTestReport {
                    ok: true,
                    protocol,
                    endpoint_url: url,
                    model: Some(target_model),
                    status_code: Some(code),
                    latency_ms,
                    reply_preview: preview,
                    discovered_models,
                    error: None,
                };
            }
            return ProviderTestReport {
                ok: false,
                protocol,
                endpoint_url: url,
                model: Some(target_model),
                status_code: Some(code),
                latency_ms,
                reply_preview: None,
                discovered_models,
                error: Some("上游返回了无法解析的 JSON 响应".to_owned()),
            };
        }

        let mut stream = response.bytes_stream();
        let mut decoder = SseDecoder::new(protocol, &route.upstream_model, &route.provider_id);
        let mut raw_buf = Vec::new();
        while let Some(chunk_res) = match tokio::time::timeout(
            PROVIDER_TEST_TIMEOUT.saturating_sub(started.elapsed()),
            stream.next(),
        )
        .await
        {
            Ok(item) => item,
            Err(_) => {
                return ProviderTestReport {
                    ok: false,
                    protocol,
                    endpoint_url: url,
                    model: Some(target_model),
                    status_code: Some(code),
                    latency_ms: started.elapsed().as_millis() as u64,
                    reply_preview: None,
                    discovered_models,
                    error: Some(format!(
                        "测试请求超时（>{}s）",
                        PROVIDER_TEST_TIMEOUT.as_secs()
                    )),
                };
            }
        } {
            match chunk_res {
                Ok(bytes) => {
                    if raw_buf.len() < 16 * 1024 {
                        let take = (16 * 1024 - raw_buf.len()).min(bytes.len());
                        raw_buf.extend_from_slice(&bytes[..take]);
                    }
                    let _ = decoder.push(&bytes);
                }
                Err(err) => {
                    return ProviderTestReport {
                        ok: false,
                        protocol,
                        endpoint_url: url,
                        model: Some(target_model),
                        status_code: Some(code),
                        latency_ms: started.elapsed().as_millis() as u64,
                        reply_preview: None,
                        discovered_models,
                        error: Some(transport_message(&err)),
                    };
                }
            }
        }

        let latency_ms = started.elapsed().as_millis() as u64;
        let (_tail, completion, stream_err) = decoder.finish();
        if let Some(err) = stream_err {
            return ProviderTestReport {
                ok: false,
                protocol,
                endpoint_url: url,
                model: Some(target_model),
                status_code: Some(code),
                latency_ms,
                reply_preview: None,
                discovered_models,
                error: Some(err),
            };
        }

        let preview = truncate_preview(if !completion.content.trim().is_empty() {
            completion.content.trim()
        } else {
            completion.thinking.trim()
        })
        .or_else(|| {
            let text = String::from_utf8_lossy(&raw_buf);
            serde_json::from_str::<Value>(&text)
                .ok()
                .and_then(|val| extract_json_reply_preview(&val))
        });

        ProviderTestReport {
            ok: true,
            protocol,
            endpoint_url: url,
            model: Some(target_model),
            status_code: Some(code),
            latency_ms,
            reply_preview: preview,
            discovered_models,
            error: None,
        }
    }

}
