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
    #[allow(clippy::too_many_arguments)]
    pub(super) async fn send_route_stream_request(
        &self,
        route: &ModelRoute,
        protocol: Protocol,
        url: &str,
        payload: &Value,
        header_timeout: Duration,
        window_id: Option<&str>,
        max_transport_retries_override: Option<usize>,
        cancel: &mut Option<&mut watch::Receiver<bool>>,
    ) -> Result<Result<reqwest::Response, (u16, String)>, LlmError> {
        let mut effective_route = route.clone();
        let mut used_oauth = false;
        let mut oauth_refreshed_on_401 = false;
        if effective_route.api_key.trim().is_empty() {
            if let Some(token) = self
                .resolve_provider_oauth_token(&route.provider_id, &route.base_url, false)
                .await?
            {
                effective_route.api_key = token;
                used_oauth = true;
            }
        }
        let mut effective_payload = if used_oauth && protocol == Protocol::OpenAiResponses {
            let mut cloned = payload.clone();
            sanitize_openai_oauth_responses_payload(&mut cloned);
            cloned
        } else {
            payload.clone()
        };
        let mut responses_replay_stripped = false;

        let effective_transport_retries = max_transport_retries_override
            .map(|cap| llm_max_retries().min(cap))
            .unwrap_or_else(llm_max_retries);
        let max_body_retries = llm_max_retries().min(MAX_TRANSIENT_HTTP_BODY_RETRIES);
        let grok_conv_id = if effective_route.vendor == Vendor::Grok {
            window_id.and_then(format_grok_conv_id)
        } else {
            None
        };
        let mut body_attempt = 0usize;
        loop {
            let http_req = apply_route_auth_and_headers(
                self.http
                    .post(url)
                    .header("Accept", "text/event-stream")
                    .header("Content-Type", "application/json")
                    .json(&effective_payload),
                &effective_route,
                protocol,
                grok_conv_id.as_deref(),
            );
            let response = match send_for_stream_with_timeouts(
                http_req,
                cancel.as_deref_mut(),
                effective_transport_retries,
                Duration::from_secs(1),
                header_timeout,
                MAX_HEADER_STALL_RETRIES,
            )
            .await
            {
                Ok(resp) => resp,
                Err(LlmError::UpstreamHttp(code, snippet)) => {
                    return Ok(Err((code, snippet)));
                }
                Err(err) => return Err(err),
            };
            if response.status().is_success() {
                return Ok(Ok(response));
            }
            let code = response.status().as_u16();
            if code == 401 && used_oauth && !oauth_refreshed_on_401 {
                oauth_refreshed_on_401 = true;
                if let Some(fresh_token) = self
                    .resolve_provider_oauth_token(&route.provider_id, &route.base_url, true)
                    .await?
                {
                    effective_route.api_key = fresh_token;
                    continue;
                }
            }
            let retry_after = parse_retry_after_secs(response.headers());
            let body_text = response.text().await.unwrap_or_default();
            let snippet: String = body_text.chars().take(2048).collect();
            if code == 400
                && protocol == Protocol::OpenAiResponses
                && !responses_replay_stripped
                && is_responses_replay_artifact_400(&snippet)
                && strip_responses_replay_artifacts(&mut effective_payload)
            {
                responses_replay_stripped = true;
                tracing::warn!(
                    model_id = %route.model_id,
                    error = %snippet,
                    "Responses upstream rejected replayed item ID or encrypted reasoning; retrying once with sanitized stateless input"
                );
                continue;
            }
            // Body-retry HTTP 400/429/500 here so deterministic quota/billing exhaustion
            // (e.g. 429 `upstream stopped after quota exhaustion` or 500 code `2056`) is
            // rejected by `is_retryable_http_body` and fails over immediately in 0 retries,
            // while transient rate limits still get bounded jittered backoff.
            let body_retry_eligible =
                matches!(code, 400 | 429 | 500) && is_retryable_http_body(code, &snippet);
            if body_retry_eligible && body_attempt < max_body_retries {
                let delay = retry_backoff_delay_with_jitter(
                    body_attempt,
                    Duration::from_secs(1),
                    retry_after,
                    window_retry_jitter_ms(window_id, body_attempt),
                );
                tracing::warn!(
                    model_id = %route.model_id,
                    http_status = code,
                    attempt = body_attempt + 1,
                    max_retries = max_body_retries,
                    backoff_ms = delay.as_millis() as u64,
                    error = %snippet,
                    "LLM upstream returned transient quota/overload HTTP error; backing off before retry"
                );
                body_attempt += 1;
                sleep_with_cancel(delay, cancel.as_deref_mut()).await?;
                continue;
            }
            return Ok(Err((code, snippet)));
        }
    }
}

impl ApiLlmClient {
    pub(super) async fn complete_inner(
        &self,
        req: CompletionRequest,
        response_format: Option<ResponseFormat>,
        events: Option<EventSink>,
        mut cancel: Option<&mut watch::Receiver<bool>>,
    ) -> Result<CompletionResponse, LlmError> {
        if is_cancelled(cancel.as_deref()) {
            return Err(LlmError::Cancelled);
        }

        // Task #81: same-group-first failover plan. When the requested model
        // belongs to a capability group, candidates are ordered by in-group
        // priority and cross-tier degradation is policy-gated; un-grouped
        // models keep the exact legacy ordering.
        let plan = self.resolve_grouped_candidates(&req.model, &req).await?;
        let candidates = plan.candidates;
        let is_auto_mode = plan.auto_route_reason.is_some();
        if let (Some(reason), Some(first)) = (plan.auto_route_reason.as_deref(), candidates.first())
        {
            tracing::info!(
                auto_reason = %reason,
                selected_model = %first.model_id,
                provider_id = %first.provider_id,
                candidate_count = candidates.len(),
                "auto model router selected healthy candidate"
            );
        }
        let mut failover_ctx = FailoverLogContext {
            requested_model: if is_auto_mode {
                AUTO_MODEL_ID.to_owned()
            } else {
                req.model.trim().to_owned()
            },
            group_of: plan.group_of,
            primary_group_id: plan.primary_group_id,
            failover_reason: plan.auto_route_reason,
        };
        let mut last_error: Option<LlmError> = None;
        let mut connected: Option<(ModelRoute, Protocol, Value, Instant, reqwest::Response)> = None;
        let mut circuit_retried = false;
        // Task #81: llm_health quota_exhausted_1h pre-check — models whose
        // trailing hour is exclusively quota/billing errors can never recover
        // by retrying; skip them (and siblings in the same provider+vendor
        // billing family, e.g. MiniMax-M4 -> MiniMax-M3.1-Flash sharing one
        // MiniMax Token Plan) as failover candidates, while still attempting
        // the *requested* model itself (`idx == 0`) so a fresh quota top-up is
        // honored.
        let mut quota_exhausted = self.quota_exhausted_models_1h();
        let (cooldown_models, cooldown_families) = self.active_cooldown_snapshot();
        quota_exhausted.extend(cooldown_models);
        let mut quota_exhausted_families: HashSet<String> = candidates
            .iter()
            .filter(|c| quota_exhausted.contains(&c.model_id))
            .map(route_quota_billing_family)
            .collect();
        quota_exhausted_families.extend(cooldown_families);

        for (idx, route) in candidates.iter().enumerate() {
            let route_family = route_quota_billing_family(route);
            let next_viable_before_call = next_viable_candidate(
                &candidates[idx + 1..],
                &quota_exhausted,
                &quota_exhausted_families,
            );
            let is_exhausted_or_cooled = quota_exhausted.contains(&route.model_id)
                || quota_exhausted_families.contains(&route_family);
            // Skip exhausted/cooled candidates — INCLUDING `idx == 0` — whenever a viable
            // backup exists, eliminating per-round wasted 429 round-trips across multi-round turns.
            // When `idx == 0` is the sole viable candidate, still attempt it to allow recovery.
            if is_exhausted_or_cooled && (idx > 0 || next_viable_before_call.is_some()) {
                let next_viable = next_viable_before_call;
                let same_family_skip = !quota_exhausted.contains(&route.model_id);
                tracing::warn!(
                    skip_model = %route.model_id,
                    billing_family = %route_family,
                    same_family_skip,
                    is_primary_cooldown_skip = idx == 0,
                    next_model = next_viable.map(|c| c.model_id.as_str()).unwrap_or_default(),
                    "LLM candidate skipped: quota/billing cooldown active (fast failover)"
                );
                if failover_ctx.primary_group_id.is_some() {
                    failover_ctx.failover_reason = Some(if same_family_skip {
                        "same_group_failover:skipped_quota_exhausted_family".to_owned()
                    } else {
                        "same_group_failover:skipped_quota_exhausted_1h".to_owned()
                    });
                }
                if last_error.is_none() {
                    last_error = Some(LlmError::CircuitOpen(format!(
                        "{}: llm_health quota_exhausted_1h; switching to a same-group backup model or topping up the plan",
                        route.model_id
                    )));
                }
                continue;
            }
            if let Err(err) = self.check_circuit(&route.provider_id) {
                if let Some(next) = next_viable_before_call {
                    if failover_ctx.primary_group_id.is_some() {
                        failover_ctx.failover_reason =
                            Some("same_group_failover:provider_circuit_open".to_owned());
                    }
                    tracing::warn!(
                        from_model = %route.model_id,
                        from_provider = %route.provider_id,
                        next_model = %next.model_id,
                        "LLM provider circuit open; failing over to backup route"
                    );
                    last_error = Some(err);
                    continue;
                }
                // Task #31: sole-candidate route with an open breaker — one
                // jittered backoff retry bounded by the remaining cooldown
                // window, so in-flight lanes survive transient upstream blips
                // instead of recording an immediate hard failure.
                let remaining = {
                    self.health
                        .load()
                        .get(&route.provider_id)
                        .map(|h| h.remaining_cooldown_secs())
                        .unwrap_or(0)
                };
                if !circuit_retried && remaining > 0 {
                    circuit_retried = true;
                    let jitter = window_retry_jitter_ms(req.window_id.as_deref(), 1);
                    let backoff = retry_backoff_delay_with_jitter(
                        1,
                        Duration::from_secs(1.min(remaining.max(1) as u64)),
                        None,
                        jitter,
                    )
                    .min(Duration::from_secs(remaining.max(1) as u64));
                    tracing::warn!(
                        provider_id = %route.provider_id,
                        remaining_cooldown_secs = remaining,
                        backoff_ms = backoff.as_millis() as u64,
                        "sole-route circuit open; backing off within cooldown before one retry"
                    );
                    if let Err(cancel_err) = sleep_with_cancel(backoff, cancel.as_deref_mut()).await
                    {
                        return Err(cancel_err);
                    }
                    self.check_circuit(&route.provider_id)?;
                } else {
                    return Err(err);
                }
            }

            let (protocol, payload) =
                build_upstream_payload_with_format(route, &req, response_format.as_ref());
            let url = route.url(protocol);
            let started = Instant::now();
            let logged_req = sanitize_log_payload(&payload);
            // Health gate: one-shot TCP reachability pre-probe (sub-second on
            // hard-fail signatures like `No route to host` / `Connection
            // refused`). When the primary LAN gateway host is offline, skip
            // the minutes-long retry ladder and fail over to the next route
            // immediately; the probe failure is network-class
            // (`LlmError::Unreachable`) so upstream consumers exempt circuit
            // breakers instead of amplifying a transient infra outage into a
            // model-attributed failure.
            if let Err(probe_err) = probe_gateway_reachable(&url).await {
                let probe_msg = probe_err.to_string();
                tracing::warn!(
                    from_model = %route.model_id,
                    from_provider = %route.provider_id,
                    next_model = next_viable_before_call.map(|c| c.model_id.as_str()).unwrap_or_default(),
                    error = %probe_msg,
                    "LLM gateway unreachable (TCP pre-probe); failing over without retry ladder"
                );
                self.log_call_ctx(CallLogEntry {
                    agent_id: req.agent_id.clone(),
                    window_id: req.window_id.clone(),
                    model_id: route.model_id.clone(),
                    provider_id: route.provider_id.clone(),
                    latency_ms: started.elapsed().as_millis() as u64,
                    status: "unreachable".into(),
                    error_message: Some(probe_msg.clone()),
                    request_body: None,
                    response_body: None,
                    ..Default::default()
                }, &failover_ctx, &route.model_id);
                // Network-class failure: do NOT mark_failure (circuit breaker
                // exemption); always allow failover to the next candidate.
                if failover_ctx.primary_group_id.is_some() {
                    failover_ctx.failover_reason =
                        Some("same_group_failover:gateway_unreachable".to_owned());
                }
                last_error = Some(probe_err);
                continue;
            }

            let header_timeout = self.stall_timeout.min(HEADER_TIMEOUT);
            // When a viable backup candidate exists, cap in-route transport retries to 1 (~2s)
            // so transient 429/502/503 fail over promptly instead of sleeping 63s on a sick route.
            let transport_retry_cap = next_viable_before_call.map(|_| 1usize);
            let response = match self
                .send_route_stream_request(
                    route,
                    protocol,
                    &url,
                    &payload,
                    header_timeout,
                    req.window_id.as_deref(),
                    transport_retry_cap,
                    &mut cancel,
                )
                .await
            {
                Ok(Ok(resp)) => resp,
                Ok(Err((code, snippet))) => {
                    let classified = LlmError::UpstreamHttp(code, snippet.clone());
                    self.mark_failure_excluding_network(&route.provider_id, &classified);
                    self.log_call_ctx(CallLogEntry {
                        agent_id: req.agent_id.clone(),
                        window_id: req.window_id.clone(),
                        model_id: route.model_id.clone(),
                        provider_id: route.provider_id.clone(),
                        latency_ms: started.elapsed().as_millis() as u64,
                        status: "error".into(),
                        error_message: Some(format!("HTTP {code}: {snippet}")),
                        request_body: Some(logged_req.clone()),
                        response_body: Some(json!({ "raw": snippet })),
                        ..Default::default()
                    }, &failover_ctx, &route.model_id);
                    let vendor_auth_rejected =
                        matches!(code, 401 | 403) && is_vendor_auth_rejected_text(&snippet);
                    if classified.is_quota_billing_class() || vendor_auth_rejected {
                        quota_exhausted_families.insert(route_family.clone());
                        self.record_auto_model_hard_failure(&route.model_id, &route_family, true);
                        self.record_model_cooldown(
                            &route.model_id,
                            &route_family,
                            Duration::from_secs(600),
                            true,
                        );
                    } else if matches!(code, 429 | 502 | 503 | 504) {
                        // Transient rate-limit 429 or upstream gateway 502/503/504 ("all upstreams
                        // failed" / router_error): apply exponential per-model cooldown
                        // (30s -> 60s -> 120s -> 240s -> 300s cap) so sustained model outages
                        // jump straight to healthy backups in 0ms without tripping provider CB.
                        let cd = self.record_transient_upstream_cooldown(&route.model_id, &route_family);
                        tracing::warn!(
                            model = %route.model_id,
                            http_status = code,
                            cooldown_secs = cd.as_secs(),
                            "per-model exponential upstream cooldown applied"
                        );
                    } else if matches!(code, 401 | 403 | 404) {
                        self.record_auto_model_hard_failure(&route.model_id, &route_family, false);
                        self.record_model_cooldown(
                            &route.model_id,
                            &route_family,
                            Duration::from_secs(300),
                            false,
                        );
                    }
                    // Task #81: quota/billing (2056/402), 429 and 5xx are
                    // transferable conditions — when the route sits in a
                    // capability group, the next in-group healthy member is
                    // tried before anything weaker. In `auto` mode, per-model
                    // 401..=404 also immediately fail over even on candidate 0.
                    let failover_eligible = is_failover_eligible_error(&classified)
                        || is_retryable_http_body(code, &snippet)
                        || (500..=599).contains(&code)
                        || ((is_auto_mode || idx > 0) && matches!(code, 401..=404));
                    let next_viable = next_viable_candidate(
                        &candidates[idx + 1..],
                        &quota_exhausted,
                        &quota_exhausted_families,
                    );
                    if let Some(next) = next_viable.filter(|_| failover_eligible) {
                        if is_auto_mode {
                            let base = failover_ctx
                                .failover_reason
                                .clone()
                                .unwrap_or_else(|| "auto".to_owned());
                            let prefix = base.split("+failover:").next().unwrap_or(&base);
                            failover_ctx.failover_reason =
                                Some(format!("{prefix}+failover:http_{code}"));
                        } else if failover_ctx.primary_group_id.is_some() {
                            failover_ctx.failover_reason = Some(format!(
                                "same_group_failover:http_{code}"
                            ));
                        }
                        tracing::warn!(
                            from_model = %route.model_id,
                            next_model = %next.model_id,
                            http_status = code,
                            "LLM route returned retryable HTTP error; failing over"
                        );
                        last_error = Some(classified);
                        continue;
                    }
                    return Err(classified);
                }
                Err(LlmError::Cancelled) => return Err(LlmError::Cancelled),
                Err(error) => {
                    self.mark_failure_excluding_network(&route.provider_id, &error);
                    if error.is_quota_billing_class() {
                        quota_exhausted_families.insert(route_family.clone());
                        self.record_model_cooldown(
                            &route.model_id,
                            &route_family,
                            Duration::from_secs(600),
                            true,
                        );
                    } else if error.is_upstream_class() {
                        let cd = self
                            .record_transient_upstream_cooldown(&route.model_id, &route_family);
                        tracing::warn!(
                            model = %route.model_id,
                            cooldown_secs = cd.as_secs(),
                            error = %error,
                            "pre-stream upstream failure triggered per-model exponential cooldown"
                        );
                    }
                    let msg = error.to_string();
                    self.log_call_ctx(CallLogEntry {
                        agent_id: req.agent_id.clone(),
                        window_id: req.window_id.clone(),
                        model_id: route.model_id.clone(),
                        provider_id: route.provider_id.clone(),
                        latency_ms: started.elapsed().as_millis() as u64,
                        status: "error".into(),
                        error_message: Some(msg.clone()),
                        request_body: Some(logged_req.clone()),
                        ..Default::default()
                    }, &failover_ctx, &route.model_id);
                    let next_viable = next_viable_candidate(
                        &candidates[idx + 1..],
                        &quota_exhausted,
                        &quota_exhausted_families,
                    );
                    if let Some(next) = next_viable {
                        if failover_ctx.primary_group_id.is_some() {
                            failover_ctx.failover_reason =
                                Some("same_group_failover:pre_stream_error".to_owned());
                        }
                        tracing::warn!(
                            from_model = %route.model_id,
                            next_model = %next.model_id,
                            error = %msg,
                            "LLM primary route failed before stream; failing over"
                        );
                        last_error = Some(LlmError::StreamError(msg));
                        continue;
                    }
                    return Err(LlmError::StreamError(msg));
                }
            };

            connected = Some((route.clone(), protocol, payload, started, response));
            break;
        }

        let Some((route, protocol, payload, started, mut response)) = connected else {
            return Err(last_error.unwrap_or_else(|| LlmError::ModelNotFound(req.model.clone())));
        };
        let logged_req = sanitize_log_payload(&payload);

        let budget = llm_timeout();
        let max_stream_retries = llm_stream_retries();
        let header_timeout = self.stall_timeout.min(HEADER_TIMEOUT);
        let url = route.url(protocol);
        let mut stream_attempt = 0usize;

        let (completion, stream_error) = loop {
            let mut stream = response.bytes_stream();
            let mut decoder = SseDecoder::new(protocol, &route.upstream_model, &route.provider_id);
            let mut emitted_content = false;
            let mut mid_stream_failure: Option<(&'static str, String)> = None;
            let mut last_progress = Instant::now();
            let mut prev_progress_ticks = 0u64;

            loop {
                if is_cancelled(cancel.as_deref()) {
                    self.log_call_ctx(CallLogEntry {
                        agent_id: req.agent_id.clone(),
                        window_id: req.window_id.clone(),
                        model_id: route.model_id.clone(),
                        provider_id: route.provider_id.clone(),
                        latency_ms: started.elapsed().as_millis() as u64,
                        status: "cancelled".into(),
                        error_message: Some("cancelled by caller".into()),
                        request_body: Some(logged_req.clone()),
                        ..Default::default()
                    }, &failover_ctx, &route.model_id);
                    return Err(LlmError::Cancelled);
                }

                let budget_rem = budget.saturating_sub(started.elapsed());
                if budget_rem.is_zero() {
                    let msg = format!("model stream exceeded {}s", budget.as_secs());
                    self.mark_failure(&route.provider_id);
                    self.log_call_ctx(CallLogEntry {
                        agent_id: req.agent_id.clone(),
                        window_id: req.window_id.clone(),
                        model_id: route.model_id.clone(),
                        provider_id: route.provider_id.clone(),
                        latency_ms: started.elapsed().as_millis() as u64,
                        status: "timeout".into(),
                        error_message: Some(msg.clone()),
                        request_body: Some(logged_req.clone()),
                        ..Default::default()
                    }, &failover_ctx, &route.model_id);
                    return Err(LlmError::StreamError(msg));
                }
                let idle_rem = self.stall_timeout.saturating_sub(last_progress.elapsed());
                if idle_rem.is_zero() {
                    mid_stream_failure = Some((
                        "timeout",
                        "stream stalled (no semantic progress)".to_owned(),
                    ));
                    break;
                }
                let wait = budget_rem.min(idle_rem);

                let next_chunk = match cancel.as_deref_mut() {
                    Some(rx) => {
                        tokio::select! {
                            biased;
                            () = wait_cancel(rx) => {
                                self.log_call_ctx(CallLogEntry {
                                    agent_id: req.agent_id.clone(),
                                    window_id: req.window_id.clone(),
                                    model_id: route.model_id.clone(),
                                    provider_id: route.provider_id.clone(),
                                    latency_ms: started.elapsed().as_millis() as u64,
                                    status: "cancelled".into(),
                                    error_message: Some("cancelled mid-stream".into()),
                                    request_body: Some(logged_req.clone()),
                                    ..Default::default()
                                }, &failover_ctx, &route.model_id);
                                return Err(LlmError::Cancelled);
                            }
                            res = tokio::time::timeout(wait, stream.next()) => res,
                        }
                    }
                    None => tokio::time::timeout(wait, stream.next()).await,
                };

                let chunk = match next_chunk {
                    Ok(Some(Ok(bytes))) => bytes,
                    Ok(Some(Err(err))) => {
                        mid_stream_failure = Some(("error", transport_message(&err)));
                        break;
                    }
                    Ok(None) => break,
                    Err(_) => {
                        let msg = if started.elapsed() >= budget || budget_rem < idle_rem {
                            format!("model stream exceeded {}s", budget.as_secs())
                        } else {
                            "stream stalled (no semantic progress)".to_owned()
                        };
                        mid_stream_failure = Some(("timeout", msg));
                        break;
                    }
                };

                let decoded = decoder.push(&chunk);
                let ticks = decoder.progress_ticks();
                if ticks > prev_progress_ticks {
                    prev_progress_ticks = ticks;
                    last_progress = Instant::now();
                }
                for ev in decoded {
                    if matches!(ev, LlmStreamEvent::ContentDelta(ref s) if !s.is_empty()) {
                        emitted_content = true;
                    }
                    if let Some(ref sink) = events {
                        let _ = sink.send(ev);
                    }
                }
            }

            // A ceiling-terminated truncation (vendor hit `max_output_tokens`, emitted its normal
            // terminal marker, and cut the tool-call JSON) must NOT be retried here: resending the
            // identical capped payload just burns the retry budget before `turn_loop` can escalate
            // `max_output_tokens`. Only genuine network EOF disconnects (no terminal marker) retry.
            let mut terminal_tool_truncation = false;
            if mid_stream_failure.is_none() {
                if let Some(reason) = decoder.incomplete_stream_reason() {
                    terminal_tool_truncation = decoder.saw_terminal_event()
                        && reason.contains("truncated tool call arguments JSON");
                    mid_stream_failure = Some(("error", reason.to_owned()));
                }
            }

            if let Some((status_label, msg)) = mid_stream_failure {
                let has_streamed_visible_text = emitted_content && events.is_some();
                let can_retry_stream = !has_streamed_visible_text
                    && !terminal_tool_truncation
                    && stream_attempt < max_stream_retries
                    && started.elapsed() < budget;
                if can_retry_stream {
                    let delay = retry_backoff_delay_with_jitter(
                        stream_attempt,
                        Duration::from_secs(1),
                        None,
                        window_retry_jitter_ms(req.window_id.as_deref(), stream_attempt),
                    );
                    tracing::warn!(
                        model_id = %route.model_id,
                        stream_attempt = stream_attempt + 1,
                        max_stream_retries,
                        backoff_ms = delay.as_millis() as u64,
                        error = %msg,
                        "LLM stream interrupted before tool execution; reconnecting cleanly"
                    );
                    sleep_with_cancel(delay, cancel.as_deref_mut()).await?;

                    let retry_resp = match self
                        .send_route_stream_request(
                            &route,
                            protocol,
                            &url,
                            &payload,
                            header_timeout,
                            req.window_id.as_deref(),
                            Some(1),
                            &mut cancel,
                        )
                        .await
                    {
                        Ok(Ok(r)) => r,
                        Ok(Err((code, snippet))) => {
                            let classified = LlmError::UpstreamHttp(code, snippet.clone());
                            self.mark_failure_excluding_network(&route.provider_id, &classified);
                            self.log_call_ctx(CallLogEntry {
                                agent_id: req.agent_id.clone(),
                                window_id: req.window_id.clone(),
                                model_id: route.model_id.clone(),
                                provider_id: route.provider_id.clone(),
                                latency_ms: started.elapsed().as_millis() as u64,
                                status: "error".into(),
                                error_message: Some(format!("HTTP {code}: {snippet}")),
                                request_body: Some(logged_req.clone()),
                                response_body: Some(json!({ "raw": snippet })),
                                ..Default::default()
                            }, &failover_ctx, &route.model_id);
                            return Err(LlmError::UpstreamHttp(code, snippet));
                        }
                        Err(LlmError::Cancelled) => return Err(LlmError::Cancelled),
                        Err(err) => {
                            let err_msg = err.to_string();
                            self.mark_failure_excluding_network(&route.provider_id, &err);
                            self.log_call_ctx(CallLogEntry {
                                agent_id: req.agent_id.clone(),
                                window_id: req.window_id.clone(),
                                model_id: route.model_id.clone(),
                                provider_id: route.provider_id.clone(),
                                latency_ms: started.elapsed().as_millis() as u64,
                                status: "error".into(),
                                error_message: Some(err_msg.clone()),
                                request_body: Some(logged_req.clone()),
                                ..Default::default()
                            }, &failover_ctx, &route.model_id);
                            return Err(LlmError::StreamError(err_msg));
                        }
                    };
                    stream_attempt += 1;
                    response = retry_resp;
                    continue;
                }

                let classified = LlmError::StreamError(msg.clone());
                self.mark_failure_excluding_network(&route.provider_id, &classified);
                self.log_call_ctx(CallLogEntry {
                    agent_id: req.agent_id.clone(),
                    window_id: req.window_id.clone(),
                    model_id: route.model_id.clone(),
                    provider_id: route.provider_id.clone(),
                    latency_ms: started.elapsed().as_millis() as u64,
                    status: status_label.into(),
                    error_message: Some(msg.clone()),
                    request_body: Some(logged_req.clone()),
                    ..Default::default()
                }, &failover_ctx, &route.model_id);
                return Err(LlmError::StreamError(msg));
            }

            let (tail_events, completion, error) = decoder.finish();
            if let Some(ref sink) = events {
                for ev in tail_events {
                    let _ = sink.send(ev);
                }
            }
            break (completion, error);
        };
        let error = stream_error;
        if let Some(error) = error {
            let classified = LlmError::StreamError(error.clone());
            self.mark_failure_excluding_network(&route.provider_id, &classified);
            self.log_call_ctx(CallLogEntry {
                agent_id: req.agent_id.clone(),
                window_id: req.window_id.clone(),
                model_id: route.model_id.clone(),
                provider_id: route.provider_id.clone(),
                prompt_tokens: completion.usage.as_ref().map(|u| u.prompt_tokens),
                completion_tokens: completion.usage.as_ref().map(|u| u.completion_tokens),
                cached_tokens: completion.usage.as_ref().and_then(|u| u.cached_tokens),
                cache_creation_tokens: completion.cache_creation_tokens,
                reasoning_tokens: completion.usage.as_ref().and_then(|u| u.reasoning_tokens),
                latency_ms: started.elapsed().as_millis() as u64,
                status: "error".into(),
                error_message: Some(error.clone()),
                request_body: Some(logged_req),
                response_body: None,
                ..Default::default()
            }, &failover_ctx, &route.model_id);
            return Err(LlmError::StreamError(error));
        }

        self.mark_success(&route.provider_id);
        let route_family = route_quota_billing_family(&route);
        self.record_auto_model_success(&route.model_id, &route_family);
        let logged_resp = serde_json::to_value(&completion)
            .ok()
            .map(|v| sanitize_log_payload(&v));
        let serving_model_id = route.model_id.clone();
        self.log_call_ctx(CallLogEntry {
            agent_id: req.agent_id,
            window_id: req.window_id,
            model_id: route.model_id,
            provider_id: route.provider_id,
            prompt_tokens: completion.usage.as_ref().map(|u| u.prompt_tokens),
            completion_tokens: completion.usage.as_ref().map(|u| u.completion_tokens),
            cached_tokens: completion.usage.as_ref().and_then(|u| u.cached_tokens),
            cache_creation_tokens: completion.cache_creation_tokens,
            reasoning_tokens: completion.usage.as_ref().and_then(|u| u.reasoning_tokens),
            latency_ms: started.elapsed().as_millis() as u64,
            status: "ok".into(),
            error_message: None,
            request_body: Some(logged_req),
            response_body: logged_resp,
            ..Default::default()
        }, &failover_ctx, &serving_model_id);

        Ok(completion)
    }
}

