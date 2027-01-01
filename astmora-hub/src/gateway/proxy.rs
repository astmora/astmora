use crate::gateway::config::{AuthMode, HeaderProfile, Protocol};
use crate::gateway::router::{select, LogEntry};
use crate::gateway::state::{GatewayState, EventLevel};
use crate::gateway::translate::{
    client_endpoint, client_protocol, join_upstream_url, router_error, translate_request,
    translate_response_json, translated_path, StreamMap, Translation,
};
use axum::body::Body;
use axum::extract::State;
use axum::http::{HeaderName, HeaderValue, Method, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use futures_util::StreamExt;
use std::net::SocketAddr;
use std::time::{Duration, Instant};

/// 未知模型未命中时触发按需刷新的冷却时间，防止无效模型名刷爆上游 /v1/models。
const MISS_REFRESH_COOLDOWN_SECS: u64 = 15;

/// 逐跳头，不转发
const HOP_BY_HOP: &[&str] = &[
    "connection",
    "host",
    "content-length",
    "transfer-encoding",
    "keep-alive",
    "proxy-authorization",
    "proxy-authenticate",
    "te",
    "upgrade",
    "expect",
];

pub async fn handle(
    State(app): State<GatewayState>,
    method: Method,
    uri: Uri,
    headers: axum::http::HeaderMap,
    body: axum::body::Bytes,
    peer: SocketAddr,
) -> Response {
    let path_query = uri
        .path_and_query()
        .map(|p| p.as_str().to_string())
        .unwrap_or_default();
    let endpoint = client_endpoint(&path_query);
    let client_proto = client_protocol(&path_query);
    let trusted = app.cfg.read().unwrap().trusted_proxies.clone();
    let (client_ip, user_agent) = request_origin(peer, &headers, &trusted);

    // 1. 多租户 key 鉴权
    let client_key = client_api_key(&headers);
    let Some(auth) = client_key.and_then(|k| app.store.verify(k)) else {
        return err_for(
            client_proto,
            StatusCode::UNAUTHORIZED,
            "invalid or missing api key",
        );
    };
    if auth.credits_depleted {
        return err_for(
            client_proto,
            StatusCode::PAYMENT_REQUIRED,
            "insufficient credits on your Astmora account; please upgrade or top up credits",
        );
    }
    if let (Some(ref hook), Some(ref aid)) = (&app.billing_hook, &auth.external_account_id) {
        if let Ok(false) = hook.check_account_credits_allowed(aid).await {
            let _ = app.store.set_account_key_depleted(aid, true);
            return err_for(
                client_proto,
                StatusCode::PAYMENT_REQUIRED,
                "insufficient credits on your Astmora account; please upgrade or top up credits",
            );
        }
    }
    if !app.store.check_quota(
        auth.key_id,
        auth.daily_limit,
        auth.monthly_limit,
        auth.daily_token_limit,
        auth.monthly_token_limit,
    ) {
        return err_for(
            client_proto,
            StatusCode::TOO_MANY_REQUESTS,
            "quota exceeded for this key",
        );
    }
    let key_id = auth.key_id;
    let external_account_id = auth.external_account_id.clone();

    // 2. 取 model（请求体小，整体缓冲；响应才需要流式）
    let model = serde_json::from_slice::<serde_json::Value>(&body)
        .ok()
        .and_then(|v| v.get("model").and_then(|m| m.as_str()).map(String::from))
        .unwrap_or_default();

    let mut config = app.cfg.read().unwrap().clone();
    let mut attempts = select(&config, &app.health, &model, &app.quotas)
        .into_iter()
        .map(|choice| (choice.upstream.clone(), choice.model))
        .collect::<Vec<_>>();
    // 上游刚发布新模型、尚未到定时扫描周期时，首次未命中立即触发一次带冷却的单飞扫描。
    if attempts.is_empty()
        && !model.is_empty()
        && config.upstreams.iter().any(|u| !u.lock_models)
    {
        match crate::gateway::catalog::refresh_provider_models_if_stale(
            &app,
            Duration::from_secs(MISS_REFRESH_COOLDOWN_SECS),
        )
        .await
        {
            Ok(_) => {
                config = app.cfg.read().unwrap().clone();
                attempts = select(&config, &app.health, &model, &app.quotas)
                    .into_iter()
                    .map(|choice| (choice.upstream.clone(), choice.model))
                    .collect::<Vec<_>>();
            }
            Err(error) => tracing::warn!("on-demand model refresh failed: {error}"),
        }
    }
    let forwarded_body = body.to_vec();
    let health = app.health.clone();
    if attempts.is_empty() {
        let message = format!("no upstream for model '{model}'");
        if let Some(id) = app.store.record_usage(crate::gateway::store::UsageRecord {
            key_id,
            model: &model,
            upstream: "-",
            path: uri.path(),
            status: None,
            latency_ms: 0,
            failover_from: None,
            error: Some("no upstream for model"),
        }) {
            app.store.set_request_body(id, &body);
            app.store.set_origin(id, &client_ip, &user_agent);
            app.store
                .set_response_body(id, &error_bytes(client_proto, &message), false);
        }
        return err_for(client_proto, StatusCode::NOT_FOUND, &message);
    }

    let started = Instant::now();
    let mut failover_from: Option<String> = None;
    let mut attempted = false;
    let mut held_response: Option<HeldResponse> = None;
    let mut blocked_status: Option<u16> = None;

    // 3. 逐个上游尝试：按请求协议选地址，仅在响应头到达前失败才切换。
    for (up, upstream_model) in &attempts {
        if let Some(status) = health.active_hold(&up.name) {
            blocked_status.get_or_insert(status);
            continue;
        }
        let Some(plan) = up.dispatch(endpoint) else {
            continue;
        };
        attempted = true;
        let (token, account_id) = if up.credential_path().is_some() {
            match app
                .accounts
                .bearer(
                    &app.client,
                    up.credential_path().unwrap_or(""),
                    up.credential_account.as_deref(),
                )
                .await
            {
                Ok(issued) => (issued.access_token, issued.account_id),
                Err(error) => {
                    tracing::warn!("upstream {} credential failed: {error}", up.name);
                    record_upstream_failure(&app, &up.name, up.cooldown_ms, "credential error");
                    failover_from = Some(up.name.clone());
                    continue;
                }
            }
        } else {
            (up.api_key.clone(), String::new())
        };
        let upstream_proto = plan.protocol;
        let attempt_body = if upstream_model == &model {
            forwarded_body.clone()
        } else {
            rewrite_model(&forwarded_body, upstream_model)
        };
        // Responses 客户端发往非 Responses 上游时，先把 codex 系工具声明压平成 function 形状，
        // 翻译层和响应还原才能认；grok 线在 adapt_grok_request 里自带这一步。
        let (attempt_body, flatten_aliases) = if plan.translate
            && client_proto == Some(Protocol::Responses)
            && upstream_proto != Protocol::Responses
            && up.header_profile != HeaderProfile::GrokCli
        {
            crate::gateway::grok_wire::flatten_client_tools(&attempt_body)
        } else {
            (attempt_body, crate::gateway::grok_wire::ToolAliases::default())
        };
        // Responses 直传上游（原生 Responses 兼容线）严格校验 namespace：经 additional_tools
        // 声明进 namespace 的 function 工具，回放的 function_call 必须带 namespace 字段
        // （裸名只认 default namespace）。客户端回放历史时按裸名发，这里按声明补齐；
        // grok 线不直传，走下面的展平，不吃这一步。
        let attempt_body = if client_proto == Some(Protocol::Responses)
            && upstream_proto == Protocol::Responses
            && up.header_profile != HeaderProfile::GrokCli
        {
            crate::gateway::grok_wire::restore_call_namespaces(&attempt_body)
        } else {
            attempt_body
        };
        let (outbound_path, outbound_body, translation) = match prepare_attempt(
            if plan.translate { client_proto } else { None },
            upstream_proto,
            &path_query,
            &attempt_body,
            &model,
        ) {
            Ok(prepared) => prepared,
            Err(message) => return err_for(client_proto, StatusCode::BAD_REQUEST, &message),
        };
        let outbound_path = if up.header_profile == HeaderProfile::OpenAiCodex {
            strip_codex_v1(&outbound_path)
        } else {
            outbound_path
        };
        let (outbound_body, grok_custom) = if up.header_profile == HeaderProfile::GrokCli {
            crate::gateway::grok_wire::adapt_grok_request(&outbound_body)
        } else {
            (outbound_body, flatten_aliases)
        };
        // Ensure OpenAI Chat streaming requests always ask the upstream for final usage chunks
        // so third-party clients cannot bypass streaming token & Credits metering.
        let outbound_body = if upstream_proto == Protocol::OpenAi
            && up.header_profile != HeaderProfile::GrokCli
            && up.header_profile != HeaderProfile::OpenAiCodex
            && outbound_path.contains("/chat/completions")
        {
            ensure_stream_include_usage(outbound_body)
        } else {
            outbound_body
        };
        let url = join_upstream_url(&plan.base_url, &outbound_path);
        let mut req = app.client.request(method.clone(), &url);
        let mut saw_anthropic_version = false;
        for (name, value) in headers.iter() {
            if skip_request_header(name.as_str(), upstream_proto) {
                continue;
            }
            if name.as_str() == "anthropic-version" {
                saw_anthropic_version = true;
            }
            if translation.is_some() && name.as_str() == "content-type" {
                continue;
            }
            if up.header_profile == HeaderProfile::Browser && name.as_str() == "user-agent" {
                continue;
            }
            req = req.header(name, value);
        }
        if translation.is_some() {
            req = req.header("content-type", "application/json");
        }
        if upstream_proto == Protocol::Anthropic && !saw_anthropic_version {
            req = req.header("anthropic-version", "2023-06-01");
        }
        req = if up.credential_path().is_some() || matches!(up.auth_mode, AuthMode::Bearer) {
            req.header("authorization", format!("Bearer {token}"))
        } else {
            req.header("x-api-key", token)
        };
        if up.header_profile == HeaderProfile::GrokCli {
            req = crate::gateway::accounts::apply_grok_cli_headers(req);
        }
        if up.header_profile == HeaderProfile::OpenAiCodex {
            req = crate::gateway::accounts::apply_openai_codex_headers(req, &account_id);
        }
        if up.header_profile == HeaderProfile::Browser {
            req = req.header("user-agent", "astmora-router/0.1");
        }
        req = req.body(outbound_body);

        let attempt = Instant::now();
        let send =
            tokio::time::timeout(Duration::from_millis(up.first_byte_timeout_ms), req.send());
        match send.await {
            Ok(Ok(resp)) if resp.status().is_success() => {
                let latency = attempt.elapsed().as_millis() as u64;
                if health.record_success(&up.name, latency) {
                    let title = format!("Upstream {} recovered", up.name);
                    let detail = format!("Latency {latency}ms");
                    let meta = serde_json::json!({
                        "upstream": up.name,
                        "latency_ms": latency,
                    });
                    app.events.push(
                        EventLevel::Info,
                        "upstream_recovered",
                        title.clone(),
                        detail.clone(),
                        Some("/overview"),
                        Some(meta.clone()),
                    );
                    crate::gateway::dispatch_alert_webhook(
                        &app,
                        "upstream_recovered",
                        "info",
                        &title,
                        &detail,
                        meta,
                    );
                }
                let usage_id = log_and_record(
                    &app,
                    key_id,
                    LogRecord {
                        model: &model,
                        upstream: &up.name,
                        path: &path_query,
                        status: Some(resp.status().as_u16()),
                        started,
                        failover_from,
                        error: None,
                        request: &body,
                        client_ip: &client_ip,
                        user_agent: &user_agent,
                    },
                );
                return stream_response(
                    resp,
                    usage_id.map(|id| UsageSink {
                        app: app.clone(),
                        usage_id: id,
                        model: model.clone(),
                        external_account_id: external_account_id.clone(),
                    }),
                    translation,
                    upstream_proto,
                    grok_custom,
                    up.header_profile == HeaderProfile::GrokCli,
                )
                .await;
            }
            Ok(Ok(resp)) => {
                let buffered = buffer_error(resp).await;
                if let Some(decision) = crate::gateway::upstream_hold::classify(
                    buffered.status.as_u16(),
                    buffered.retry_after,
                    &buffered.body,
                ) {
                    if health.hold(&up.name, decision.duration, buffered.status.as_u16()) {
                        let title = format!("Upstream {} stopped", up.name);
                        let detail = format!(
                            "HTTP {} · held {}s",
                            buffered.status.as_u16(),
                            decision.duration.as_secs()
                        );
                        let meta = serde_json::json!({
                            "upstream": up.name,
                            "status": buffered.status.as_u16(),
                            "duration_secs": decision.duration.as_secs(),
                        });
                        app.events.push(
                            EventLevel::Error,
                            "upstream_held",
                            title.clone(),
                            detail.clone(),
                            Some("/overview"),
                            Some(meta.clone()),
                        );
                        crate::gateway::dispatch_alert_webhook(
                            &app,
                            "upstream_held",
                            "error",
                            &title,
                            &detail,
                            meta,
                        );
                    }
                    tracing::warn!(
                        "upstream {} held for {}s after HTTP {}",
                        up.name,
                        decision.duration.as_secs(),
                        buffered.status.as_u16()
                    );
                    held_response = Some(HeldResponse {
                        upstream: up.name.clone(),
                        status: buffered.status.as_u16(),
                        headers: buffered.headers,
                        body: buffered.body,
                        translation,
                        failover_from: failover_from
                            .clone()
                            .filter(|prev| prev != &up.name),
                    });
                    failover_from = Some(up.name.clone());
                    continue;
                }
                if buffered.status == StatusCode::TOO_MANY_REQUESTS {
                    record_upstream_failure(&app, &up.name, up.cooldown_ms, "HTTP 429");
                    failover_from = Some(up.name.clone());
                    continue;
                }
                // 软失败（404/408/5xx）：不是凭证问题，但换下一跳多半能救，先试完剩余候选；
                // 全都挂了再把最后一条上游错误原样回放给客户端（复用 held_response 的回放口）。
                // 没有这一步，中继分组的池枯 503、分组漂移 404 会直接打在客户端脸上。
                if buffered.status.as_u16() == 404
                    || buffered.status.as_u16() == 408
                    || buffered.status.is_server_error()
                {
                    record_upstream_failure(
                        &app,
                        &up.name,
                        up.cooldown_ms,
                        &format!("HTTP {}", buffered.status.as_u16()),
                    );
                    held_response = Some(HeldResponse {
                        upstream: up.name.clone(),
                        status: buffered.status.as_u16(),
                        headers: buffered.headers,
                        body: buffered.body,
                        translation,
                        failover_from: failover_from
                            .clone()
                            .filter(|prev| prev != &up.name),
                    });
                    failover_from = Some(up.name.clone());
                    continue;
                }
                let usage_id = log_and_record(
                    &app,
                    key_id,
                    LogRecord {
                        model: &model,
                        upstream: &up.name,
                        path: &path_query,
                        status: Some(buffered.status.as_u16()),
                        started,
                        failover_from: failover_from.clone(),
                        error: Some("upstream error status"),
                        request: &body,
                        client_ip: &client_ip,
                        user_agent: &user_agent,
                    },
                );
                let shown = client_error_body(buffered.body, translation.as_ref());
                if let Some(id) = usage_id {
                    app.store.set_response_body(id, &shown, false);
                }
                return passthrough_error(
                    buffered.status,
                    &buffered.headers,
                    shown,
                    translation.is_some(),
                );
            }
            Ok(Err(e)) => {
                tracing::warn!("upstream {} request failed: {e}", up.name);
                record_upstream_failure(&app, &up.name, up.cooldown_ms, "connection error");
            }
            Err(_) => {
                tracing::warn!("upstream {} first-byte timeout", up.name);
                record_upstream_failure(&app, &up.name, up.cooldown_ms, "first-byte timeout");
            }
        }
        failover_from = Some(up.name.clone());
    }

    if let Some(held) = held_response {
        let code = StatusCode::from_u16(held.status).unwrap_or(StatusCode::FORBIDDEN);
        let message = stopped_message(held.status);
        let usage_id = log_and_record(
            &app,
            key_id,
            LogRecord {
                model: &model,
                upstream: &held.upstream,
                path: &path_query,
                status: Some(held.status),
                started,
                failover_from: held.failover_from,
                error: Some(message),
                request: &body,
                client_ip: &client_ip,
                user_agent: &user_agent,
            },
        );
        let shown = client_error_body(held.body, held.translation.as_ref());
        if let Some(id) = usage_id {
            app.store.set_response_body(id, &shown, false);
        }
        return passthrough_error(code, &held.headers, shown, held.translation.is_some());
    }
    if let Some(status) = blocked_status.filter(|_| !attempted) {
        let code = StatusCode::from_u16(status).unwrap_or(StatusCode::FORBIDDEN);
        let message = stopped_message(status);
        let usage_id = log_and_record(
            &app,
            key_id,
            LogRecord {
                model: &model,
                upstream: "-",
                path: &path_query,
                status: Some(status),
                started,
                failover_from: None,
                error: Some(message),
                request: &body,
                client_ip: &client_ip,
                user_agent: &user_agent,
            },
        );
        if let Some(id) = usage_id {
            app.store
                .set_response_body(id, &error_bytes(client_proto, message), false);
        }
        return err_for(client_proto, code, message);
    }

    let protocol_missing = !attempted;
    let message = if protocol_missing {
        "no upstream exposes this protocol"
    } else {
        "all upstreams failed"
    };
    let usage_id = log_and_record(
        &app,
        key_id,
        LogRecord {
            model: &model,
            upstream: "-",
            path: &path_query,
            status: None,
            started,
            failover_from,
            error: Some(message),
            request: &body,
            client_ip: &client_ip,
            user_agent: &user_agent,
        },
    );
    if let Some(id) = usage_id {
        app.store
            .set_response_body(id, &error_bytes(client_proto, message), false);
    }
    if protocol_missing {
        return err_for(
            client_proto,
            StatusCode::NOT_FOUND,
            "no upstream exposes this protocol",
        );
    }
    err_for(
        client_proto,
        StatusCode::BAD_GATEWAY,
        "all upstreams failed",
    )
}

fn record_upstream_failure(app: &GatewayState, name: &str, cooldown_ms: u64, reason: &str) {
    if let Some(failures) = app
        .health
        .record_failure(name, Duration::from_millis(cooldown_ms))
    {
        let title = format!("Upstream {name} cooling down");
        let detail = format!("{failures} consecutive failures · {reason}");
        let meta = serde_json::json!({
            "upstream": name,
            "failures": failures,
            "reason": reason,
            "cooldown_ms": cooldown_ms,
        });
        app.events.push(
            EventLevel::Warning,
            "upstream_cooldown",
            title.clone(),
            detail.clone(),
            Some("/overview"),
            Some(meta.clone()),
        );
        crate::gateway::dispatch_alert_webhook(
            app,
            "upstream_cooldown",
            "warning",
            &title,
            &detail,
            meta,
        );
    }
}

/// Codex 接口在 `/responses`。客户端路径里的 `/v1` 前缀要拿掉。
fn strip_codex_v1(path_and_query: &str) -> String {
    let (path, query) = path_and_query
        .split_once('?')
        .map(|(path, query)| (path, Some(query)))
        .unwrap_or((path_and_query, None));
    let path = path
        .strip_prefix("/v1")
        .filter(|rest| rest.is_empty() || rest.starts_with('/'))
        .unwrap_or(path);
    let path = if path.is_empty() { "/" } else { path };
    match query {
        Some(query) if !query.is_empty() => format!("{path}?{query}"),
        _ => path.to_string(),
    }
}

/// For OpenAI Chat Completions with `"stream": true`, automatically inject
/// `"stream_options": {"include_usage": true}` when not already present so streaming token
/// metering works reliably even for third-party clients.
fn ensure_stream_include_usage(body: Vec<u8>) -> Vec<u8> {
    let Ok(mut val) = serde_json::from_slice::<serde_json::Value>(&body) else {
        return body;
    };
    let Some(obj) = val.as_object_mut() else {
        return body;
    };
    if obj.get("stream").and_then(serde_json::Value::as_bool) != Some(true) {
        return body;
    }
    match obj.get_mut("stream_options") {
        Some(serde_json::Value::Object(opts)) => {
            if opts.get("include_usage").and_then(serde_json::Value::as_bool) == Some(true) {
                return body;
            }
            opts.insert("include_usage".to_owned(), serde_json::Value::Bool(true));
        }
        None => {
            obj.insert(
                "stream_options".to_owned(),
                serde_json::json!({ "include_usage": true }),
            );
        }
        _ => return body,
    }
    serde_json::to_vec(&val).unwrap_or(body)
}

/// 把 JSON 请求体里的 model 换成这一跳的模型。非 JSON 原样返回。
fn rewrite_model(body: &[u8], model: &str) -> Vec<u8> {
    let Ok(mut value) = serde_json::from_slice::<serde_json::Value>(body) else {
        return body.to_vec();
    };
    let Some(object) = value.as_object_mut() else {
        return body.to_vec();
    };
    object.insert(
        "model".to_string(),
        serde_json::Value::String(model.to_string()),
    );
    serde_json::to_vec(&value).unwrap_or_else(|_| body.to_vec())
}

fn prepare_attempt(
    client_proto: Option<Protocol>,
    upstream_proto: Protocol,
    path_query: &str,
    body: &[u8],
    public_model: &str,
) -> Result<(String, Vec<u8>, Option<Translation>), String> {
    let Some(source) = client_proto else {
        return Ok((path_query.to_string(), body.to_vec(), None));
    };
    if source == upstream_proto {
        return Ok((path_query.to_string(), body.to_vec(), None));
    }
    let parsed = serde_json::from_slice::<serde_json::Value>(body)
        .map_err(|_| "request body must be JSON".to_string())?;
    let converted = translate_request(&parsed, source, upstream_proto)?;
    let stream = converted
        .get("stream")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false);
    let outbound = serde_json::to_vec(&converted).map_err(|error| error.to_string())?;
    Ok((
        translated_path(upstream_proto).to_string(),
        outbound,
        Some(Translation {
            from: upstream_proto,
            to: source,
            public_model: public_model.to_string(),
            stream,
        }),
    ))
}

fn skip_request_header(name: &str, target: Protocol) -> bool {
    if HOP_BY_HOP.contains(&name)
        || name == "authorization"
        || name == "x-api-key"
        || name == "accept-encoding"
    {
        return true;
    }
    target != Protocol::Anthropic && (name == "anthropic-version" || name == "anthropic-beta")
}

fn client_api_key(headers: &axum::http::HeaderMap) -> Option<&str> {
    headers
        .get("authorization")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "))
        .or_else(|| {
            headers
                .get("x-api-key")
                .and_then(|value| value.to_str().ok())
        })
}

fn resolve_client_ip(
    peer: SocketAddr,
    headers: &axum::http::HeaderMap,
    trusted: &[String],
) -> String {
    if crate::gateway::config::ip_matches_trusted(peer.ip(), trusted) {
        if let Some(xff) = headers
            .get("x-forwarded-for")
            .and_then(|v| v.to_str().ok())
        {
            if let Some(resolved) = crate::http::extract_client_ip_from_xff(xff, |ip| {
                crate::gateway::config::ip_matches_trusted(ip, trusted)
            }) {
                return resolved;
            }
        }
        if let Some(xri) = headers.get("x-real-ip").and_then(|v| v.to_str().ok()) {
            let trimmed = xri.trim();
            if let Ok(ip) = trimmed.parse::<std::net::IpAddr>() {
                return ip.to_canonical().to_string();
            }
        }
    }
    peer.ip().to_canonical().to_string()
}

/// 来源 IP 只采信 trusted_proxies 上的转发头。客户端是 User-Agent，最长 512 个字符。
fn request_origin(
    peer: SocketAddr,
    headers: &axum::http::HeaderMap,
    trusted: &[String],
) -> (String, String) {
    let client_ip = resolve_client_ip(peer, headers, trusted);
    let user_agent = headers
        .get(axum::http::header::USER_AGENT)
        .and_then(|value| value.to_str().ok())
        .map(|value| value.chars().take(512).collect::<String>())
        .unwrap_or_default();
    (client_ip, user_agent)
}

/// 上游被熔断判定后暂存的错误响应；所有候选都失败时原样回放给客户端。
struct HeldResponse {
    upstream: String,
    status: u16,
    headers: reqwest::header::HeaderMap,
    body: Vec<u8>,
    translation: Option<Translation>,
    failover_from: Option<String>,
}

/// log_and_record 的入参：一次请求写入 usage 流水与运行日志所需的全部要素。
struct LogRecord<'a> {
    model: &'a str,
    upstream: &'a str,
    path: &'a str,
    status: Option<u16>,
    started: Instant,
    failover_from: Option<String>,
    error: Option<&'a str>,
    request: &'a [u8],
    client_ip: &'a str,
    user_agent: &'a str,
}

fn log_and_record(app: &GatewayState, key_id: i64, rec: LogRecord<'_>) -> Option<i64> {
    let latency_ms = rec.started.elapsed().as_millis() as u64;
    let failover_from = rec
        .failover_from
        .filter(|prev| !prev.is_empty() && prev != rec.upstream);
    app.log.push(LogEntry {
        id: 0,
        ts_ms: 0,
        model: rec.model.into(),
        path: rec.path.into(),
        upstream: rec.upstream.into(),
        status: rec.status,
        latency_ms,
        failover_from: failover_from.clone(),
        error: rec.error.map(String::from),
    });
    let id = app.store.record_usage(crate::gateway::store::UsageRecord {
        key_id,
        model: rec.model,
        upstream: rec.upstream,
        path: rec.path,
        status: rec.status,
        latency_ms,
        failover_from: failover_from.as_deref(),
        error: rec.error,
    })?;
    app.store.set_request_body(id, rec.request);
    app.store.set_origin(id, rec.client_ip, rec.user_agent);
    Some(id)
}

fn error_bytes(protocol: Option<Protocol>, message: &str) -> Vec<u8> {
    serde_json::to_vec(&router_error(protocol.unwrap_or(Protocol::OpenAi), message))
        .unwrap_or_default()
}

fn client_error_body(body: Vec<u8>, translation: Option<&Translation>) -> Vec<u8> {
    translation
        .and_then(|item| {
            translate_response_json(&body, item.from, item.to, &item.public_model).ok()
        })
        .unwrap_or(body)
}

#[derive(Default)]
struct ResponseCapture {
    buf: Vec<u8>,
    truncated: bool,
}

impl ResponseCapture {
    fn push(&mut self, chunk: &[u8]) {
        if chunk.is_empty() {
            return;
        }
        if self.buf.len() >= crate::gateway::store::BODY_PREVIEW_LIMIT {
            self.truncated = true;
            return;
        }
        let room = crate::gateway::store::BODY_PREVIEW_LIMIT - self.buf.len();
        if chunk.len() > room {
            self.buf.extend_from_slice(&chunk[..room]);
            self.truncated = true;
        } else {
            self.buf.extend_from_slice(chunk);
        }
    }
}

struct UsageSink {
    app: GatewayState,
    usage_id: i64,
    model: String,
    external_account_id: Option<String>,
}

impl UsageSink {
    fn finalize(self, counts: UsageCounts, body: &[u8], truncated: bool) {
        let total_input = counts
            .billable_input
            .saturating_add(counts.cached_input)
            .saturating_add(counts.cache_creation);
        self.app
            .store
            .set_token_usage(self.usage_id, total_input, counts.output);
        self.app
            .store
            .set_response_body(self.usage_id, body, truncated);
        let credits = self
            .app
            .cfg
            .read()
            .unwrap()
            .pricing
            .compute_credits_detailed(
                &self.model,
                counts.billable_input,
                counts.cached_input,
                counts.cache_creation,
                counts.output,
            );
        if credits > 0 {
            self.app.store.set_credits_cost(self.usage_id, credits);
            if let Some(account_id) = self.external_account_id {
                crate::gateway::pricing::spawn_settle_consumption(
                    self.app,
                    crate::gateway::pricing::CreditSettleEvent {
                        account_id,
                        ref_id: format!("router_usage:{}", self.usage_id),
                        model: self.model,
                        input_tokens: counts.billable_input,
                        cached_input_tokens: counts.cached_input,
                        cache_creation_tokens: counts.cache_creation,
                        output_tokens: counts.output,
                        credits,
                    },
                );
            }
        }
    }
}

/// 流结束或客户端断开时把已看到的响应正文落库，并向 Hub 结算 Credits。
#[derive(Default)]
struct StreamTail {
    usage: TokenUsage,
    capture: ResponseCapture,
    sink: Option<UsageSink>,
}

impl Drop for StreamTail {
    fn drop(&mut self) {
        let Some(sink) = self.sink.take() else {
            return;
        };
        let usage = std::mem::take(&mut self.usage);
        let capture = std::mem::take(&mut self.capture);
        let counts = usage.finish_with_body(&capture.buf);
        sink.finalize(counts, &capture.buf, capture.truncated);
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct UsageCounts {
    billable_input: u64,
    cached_input: u64,
    cache_creation: u64,
    output: u64,
}

impl UsageCounts {
    fn is_zero(self) -> bool {
        self.billable_input == 0
            && self.cached_input == 0
            && self.cache_creation == 0
            && self.output == 0
    }
}

#[derive(Default)]
struct TokenUsage {
    pending: Vec<u8>,
    counts: UsageCounts,
}

impl TokenUsage {
    fn push(&mut self, bytes: &[u8]) {
        self.pending.extend_from_slice(bytes);
        while let Some(newline) = self.pending.iter().position(|byte| *byte == b'\n') {
            let line: Vec<_> = self.pending.drain(..=newline).collect();
            self.parse_line(&line);
        }
    }

    /// Finalize line-based SSE parsing, falling back to full-body JSON parsing when an upstream
    /// returned a non-streaming multi-line pretty-printed JSON payload.
    fn finish_with_body(mut self, full_body: &[u8]) -> UsageCounts {
        if !self.pending.is_empty() {
            let tail = std::mem::take(&mut self.pending);
            self.parse_line(&tail);
        }
        if self.counts.is_zero() && !full_body.is_empty() {
            if let Ok(value) = serde_json::from_slice::<serde_json::Value>(full_body) {
                self.extract_from_value(&value);
            }
        }
        self.counts
    }

    fn parse_line(&mut self, line: &[u8]) {
        let line = line.strip_suffix(b"\n").unwrap_or(line);
        let line = line.strip_suffix(b"\r").unwrap_or(line);
        let line = line.strip_prefix(b"data:").unwrap_or(line).trim_ascii();
        if line.is_empty() || line == b"[DONE]" {
            return;
        }
        let Ok(value) = serde_json::from_slice::<serde_json::Value>(line) else {
            return;
        };
        self.extract_from_value(&value);
    }

    fn extract_from_value(&mut self, value: &serde_json::Value) {
        let usage = value
            .get("usage")
            .or_else(|| value.pointer("/message/usage"))
            .or_else(|| value.pointer("/response/usage"));
        let Some(usage) = usage else { return };

        // Anthropic separates `input_tokens` (non-cached), `cache_read_input_tokens`, and
        // `cache_creation_input_tokens`. OpenAI includes cached tokens inside `prompt_tokens`
        // / `input_tokens` and reports `prompt_tokens_details.cached_tokens` /
        // `input_tokens_details.cached_tokens`.
        let anthropic_cache_read = usage
            .get("cache_read_input_tokens")
            .and_then(serde_json::Value::as_u64);
        let anthropic_cache_create = usage
            .get("cache_creation_input_tokens")
            .and_then(serde_json::Value::as_u64);
        let openai_cached = usage
            .pointer("/prompt_tokens_details/cached_tokens")
            .or_else(|| usage.pointer("/input_tokens_details/cached_tokens"))
            .and_then(serde_json::Value::as_u64);

        if let Some(raw_in) = usage
            .get("prompt_tokens")
            .or_else(|| usage.get("input_tokens"))
            .and_then(serde_json::Value::as_u64)
        {
            if anthropic_cache_read.is_some() || anthropic_cache_create.is_some() {
                self.counts.billable_input = raw_in;
                if let Some(cr) = anthropic_cache_read {
                    self.counts.cached_input = cr;
                }
                if let Some(cc) = anthropic_cache_create {
                    self.counts.cache_creation = cc;
                }
            } else if let Some(cached) = openai_cached {
                self.counts.cached_input = cached.min(raw_in);
                self.counts.billable_input = raw_in.saturating_sub(self.counts.cached_input);
            } else {
                self.counts.billable_input = raw_in;
            }
        } else {
            if let Some(cr) = anthropic_cache_read {
                self.counts.cached_input = cr;
            }
            if let Some(cc) = anthropic_cache_create {
                self.counts.cache_creation = cc;
            }
        }

        if let Some(out) = usage
            .get("completion_tokens")
            .or_else(|| usage.get("output_tokens"))
            .and_then(serde_json::Value::as_u64)
        {
            self.counts.output = out;
        }
    }
}

async fn stream_response(
    resp: reqwest::Response,
    token_sink: Option<UsageSink>,
    translation: Option<Translation>,
    upstream_proto: Protocol,
    grok_custom: crate::gateway::grok_wire::ToolAliases,
    fix_grok_arguments: bool,
) -> Response {
    let status = StatusCode::from_u16(resp.status().as_u16()).unwrap_or(StatusCode::BAD_GATEWAY);
    let content_type = resp
        .headers()
        .get("content-type")
        .and_then(|value| value.to_str().ok())
        .unwrap_or("")
        .to_string();
    let streaming = translation.as_ref().is_some_and(|item| item.stream)
        && status.is_success()
        && !content_type.contains("application/json");
    if translation.is_some() && !streaming {
        return buffered_translation(resp, status, token_sink, translation, grok_custom).await;
    }

    let mut builder = Response::builder().status(status);
    builder = copy_response_headers(builder, &resp, translation.is_some());
    if streaming {
        builder = builder.header("content-type", "text/event-stream");
    }
    let map = match translation.as_ref() {
        Some(item) if streaming => StreamMap::from_translation(item),
        None if upstream_proto == Protocol::Responses
            && content_type.contains("text/event-stream") =>
        {
            StreamMap::responses_passthrough()
        }
        _ => StreamMap::passthrough(),
    };
    let json_mode = content_type.contains("application/json");
    let mut restore = crate::gateway::grok_wire::GrokRestore::new(grok_custom, json_mode);
    if fix_grok_arguments {
        restore = restore.fix_arguments();
    }
    let stream = futures_util::stream::unfold(
        (
            resp.bytes_stream(),
            StreamTail {
                usage: TokenUsage::default(),
                capture: ResponseCapture::default(),
                sink: token_sink,
            },
            map,
            restore,
        ),
        |(mut source, mut tail, mut map, mut restore)| async move {
            loop {
                match source.next().await {
                    Some(Ok(chunk)) => {
                        let out = restore.push(&map.push(&chunk));
                        if out.is_empty() {
                            continue;
                        }
                        tail.usage.push(&out);
                        tail.capture.push(&out);
                        return Some((
                            Ok::<_, reqwest::Error>(axum::body::Bytes::from(out)),
                            (source, tail, map, restore),
                        ));
                    }
                    Some(Err(error)) => {
                        let mut extra = map.finish();
                        extra.extend(restore.finish());
                        if !extra.is_empty() {
                            tail.usage.push(&extra);
                            tail.capture.push(&extra);
                        }
                        drop(tail);
                        return Some((Err(error), (source, StreamTail::default(), map, restore)));
                    }
                    None => {
                        let mut extra = map.finish();
                        extra.extend(restore.finish());
                        if !extra.is_empty() {
                            tail.usage.push(&extra);
                            tail.capture.push(&extra);
                            return Some((
                                Ok(axum::body::Bytes::from(extra)),
                                (source, tail, map, restore),
                            ));
                        }
                        drop(tail);
                        return None;
                    }
                }
            }
        },
    );
    builder
        .body(Body::from_stream(stream))
        .unwrap_or_else(|e| (StatusCode::BAD_GATEWAY, e.to_string()).into_response())
}

async fn buffered_translation(
    resp: reqwest::Response,
    status: StatusCode,
    token_sink: Option<UsageSink>,
    translation: Option<Translation>,
    aliases: crate::gateway::grok_wire::ToolAliases,
) -> Response {
    let headers = copy_response_headers(Response::builder().status(status), &resp, true);
    let collected = resp.bytes().await.unwrap_or_default();
    let body = translation
        .as_ref()
        .and_then(|item| {
            translate_response_json(&collected, item.from, item.to, &item.public_model).ok()
        })
        .unwrap_or_else(|| collected.to_vec());
    // chat 翻译线的非流式响应同样要把压平的工具调用还原回客户端形状。
    let body = crate::gateway::grok_wire::restore_grok_json(&body, &aliases);
    if let Some(sink) = token_sink {
        let mut usage = TokenUsage::default();
        usage.push(&body);
        let counts = usage.finish_with_body(&body);
        sink.finalize(counts, &body, false);
    }
    headers
        .header("content-type", "application/json")
        .body(Body::from(body))
        .unwrap_or_else(|error| (StatusCode::BAD_GATEWAY, error.to_string()).into_response())
}

fn copy_response_headers(
    mut builder: axum::http::response::Builder,
    resp: &reqwest::Response,
    translating: bool,
) -> axum::http::response::Builder {
    for (name, value) in resp.headers().iter() {
        if HOP_BY_HOP.contains(&name.as_str()) {
            continue;
        }
        let forward = if translating {
            name.as_str() == "cache-control" || name.as_str() == "x-request-id"
        } else {
            name.as_str() == "content-type"
                || name.as_str() == "content-encoding"
                || name.as_str() == "cache-control"
                || name.as_str() == "x-request-id"
        };
        if forward {
            builder = builder.header(
                HeaderName::from_bytes(name.as_str().as_bytes()).unwrap(),
                HeaderValue::from_bytes(value.as_bytes()).unwrap(),
            );
        }
    }
    builder
}

struct BufferedError {
    status: StatusCode,
    retry_after: Option<Duration>,
    headers: reqwest::header::HeaderMap,
    body: Vec<u8>,
}

fn decode_gzip_if_needed(body: Vec<u8>, is_gzip_header: bool) -> (Vec<u8>, bool) {
    let looks_gzip = is_gzip_header || (body.len() >= 2 && body[0] == 0x1f && body[1] == 0x8b);
    if !looks_gzip {
        return (body, false);
    }
    use std::io::Read;
    const MAX_DECOMPRESSED_ERROR_BYTES: u64 = 4 * 1024 * 1024;
    let mut decoder = flate2::read::GzDecoder::new(body.as_slice()).take(MAX_DECOMPRESSED_ERROR_BYTES);
    let mut out = Vec::new();
    match decoder.read_to_end(&mut out) {
        Ok(n) if n > 0 => (out, true),
        _ => (body, false),
    }
}

async fn buffer_error(resp: reqwest::Response) -> BufferedError {
    let status = resp.status();
    let retry_after = resp
        .headers()
        .get(reqwest::header::RETRY_AFTER)
        .and_then(|value| value.to_str().ok())
        .and_then(crate::gateway::upstream_hold::parse_retry_after);
    let mut headers = resp.headers().clone();
    let is_gzip = headers
        .get(reqwest::header::CONTENT_ENCODING)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.to_ascii_lowercase().contains("gzip"));
    let raw_body = resp.bytes().await.unwrap_or_default().to_vec();
    let (body, decoded) = decode_gzip_if_needed(raw_body, is_gzip);
    if decoded {
        headers.remove(reqwest::header::CONTENT_ENCODING);
        headers.remove(reqwest::header::CONTENT_LENGTH);
    }
    BufferedError {
        status,
        retry_after,
        headers,
        body,
    }
}

fn stopped_message(status: u16) -> &'static str {
    match status {
        401 | 403 => "upstream stopped after the vendor rejected the credential",
        402 | 429 => "upstream stopped after quota exhaustion",
        404 => "upstream model or endpoint not found",
        408 | 504 => "upstream request timed out",
        500..=599 => "upstream service error or overloaded",
        _ => "upstream returned an error status",
    }
}

fn passthrough_error(
    status: StatusCode,
    headers: &reqwest::header::HeaderMap,
    body: Vec<u8>,
    force_json: bool,
) -> Response {
    let mut builder = Response::builder().status(status);
    for (name, value) in headers.iter() {
        if force_json && name.as_str() == "content-type" {
            continue;
        }
        if !matches!(
            name.as_str(),
            "content-type" | "cache-control" | "x-request-id"
        ) {
            continue;
        }
        let Ok(header_name) = HeaderName::from_bytes(name.as_str().as_bytes()) else {
            continue;
        };
        let Ok(header_value) = HeaderValue::from_bytes(value.as_bytes()) else {
            continue;
        };
        builder = builder.header(header_name, header_value);
    }
    if force_json {
        builder = builder.header("content-type", "application/json");
    }
    builder
        .body(Body::from(body))
        .unwrap_or_else(|error| (StatusCode::BAD_GATEWAY, error.to_string()).into_response())
}

fn err_for(protocol: Option<Protocol>, status: StatusCode, msg: &str) -> Response {
    let body = router_error(protocol.unwrap_or(Protocol::OpenAi), msg);
    (status, axum::Json(body)).into_response()
}

#[cfg(test)]
mod tests {
    use super::{client_api_key, request_origin};
    use axum::http::{HeaderMap, HeaderValue};

    #[test]
    fn accepts_openai_bearer_client_keys() {
        let mut headers = HeaderMap::new();
        headers.insert(
            "authorization",
            HeaderValue::from_static("Bearer client-key"),
        );
        assert_eq!(client_api_key(&headers), Some("client-key"));
    }

    #[test]
    fn accepts_anthropic_api_key_client_keys() {
        let mut headers = HeaderMap::new();
        headers.insert("x-api-key", HeaderValue::from_static("client-key"));
        assert_eq!(client_api_key(&headers), Some("client-key"));
    }

    #[test]
    fn origin_keeps_the_peer_ip_when_forwarded_headers_are_untrusted() {
        let trusted = vec!["127.0.0.0/8".to_string()];
        let mut headers = HeaderMap::new();
        headers.insert("x-forwarded-for", HeaderValue::from_static("203.0.113.8"));
        headers.insert(
            "user-agent",
            HeaderValue::from_str(&"a".repeat(600)).unwrap(),
        );
        let (ip, agent) = request_origin(
            std::net::SocketAddr::from(([127, 0, 0, 1], 9)),
            &headers,
            &trusted,
        );
        assert_eq!(ip, "203.0.113.8");
        assert_eq!(agent.len(), 512);
        let (ip, _) = request_origin(
            std::net::SocketAddr::from(([198, 51, 100, 9], 9)),
            &headers,
            &trusted,
        );
        assert_eq!(ip, "198.51.100.9");
    }

    #[test]
    fn extracts_openai_and_anthropic_token_usage_from_sse() {
        let mut usage = super::TokenUsage::default();
        usage.push(b"data: {\"usage\":{\"prompt_tokens\":12,\"completion_tokens\":7}}\n");
        usage.push(b"event: message_delta\ndata: {\"message\":{\"usage\":{\"input_tokens\":5,\"output_tokens\":3}}}");
        let counts = usage.finish_with_body(&[]);
        assert_eq!((counts.billable_input, counts.output), (5, 3));
    }

    #[test]
    fn extracts_multiline_pretty_json_and_cache_tokens() {
        let pretty_openai = br#"{
  "id": "chatcmpl-1",
  "usage": {
    "prompt_tokens": 1000,
    "completion_tokens": 200,
    "prompt_tokens_details": {
      "cached_tokens": 800
    }
  }
}"#;
        let mut usage = super::TokenUsage::default();
        usage.push(pretty_openai);
        let counts = usage.finish_with_body(pretty_openai);
        assert_eq!(counts.billable_input, 200);
        assert_eq!(counts.cached_input, 800);
        assert_eq!(counts.cache_creation, 0);
        assert_eq!(counts.output, 200);

        let pretty_anthropic = br#"{
  "id": "msg-1",
  "usage": {
    "input_tokens": 300,
    "cache_read_input_tokens": 1200,
    "cache_creation_input_tokens": 400,
    "output_tokens": 150
  }
}"#;
        let mut ant = super::TokenUsage::default();
        ant.push(pretty_anthropic);
        let ant_counts = ant.finish_with_body(pretty_anthropic);
        assert_eq!(ant_counts.billable_input, 300);
        assert_eq!(ant_counts.cached_input, 1200);
        assert_eq!(ant_counts.cache_creation, 400);
        assert_eq!(ant_counts.output, 150);
    }

    #[test]
    fn injects_stream_include_usage_only_when_streaming() {
        let stream_req = br#"{"model":"gpt-4o","stream":true,"messages":[{"role":"user","content":"hi"}]}"#;
        let out = super::ensure_stream_include_usage(stream_req.to_vec());
        let v: serde_json::Value = serde_json::from_slice(&out).unwrap();
        assert_eq!(v["stream_options"]["include_usage"], true);

        let non_stream = br#"{"model":"gpt-4o","messages":[{"role":"user","content":"hi"}]}"#;
        let out_non = super::ensure_stream_include_usage(non_stream.to_vec());
        assert_eq!(out_non.as_slice(), non_stream.as_slice());

        let explicit_false = br#"{"model":"gpt-4o","stream":true,"stream_options":{"include_usage":false}}"#;
        let out_explicit = super::ensure_stream_include_usage(explicit_false.to_vec());
        let v_exp: serde_json::Value = serde_json::from_slice(&out_explicit).unwrap();
        assert_eq!(v_exp["stream_options"]["include_usage"], true);
    }

    #[test]
    fn skips_accept_encoding_and_decodes_gzip_error_bodies() {
        use flate2::{write::GzEncoder, Compression};
        use std::io::Write;

        assert!(super::skip_request_header("accept-encoding", super::Protocol::OpenAi));

        let plain = br#"{"error":"model not found"}"#;
        let mut enc = GzEncoder::new(Vec::new(), Compression::default());
        enc.write_all(plain).unwrap();
        let gz = enc.finish().unwrap();

        let (decoded, was_gzip) = super::decode_gzip_if_needed(gz, true);
        assert!(was_gzip);
        assert_eq!(decoded, plain);

        let (unchanged, was_gzip_plain) = super::decode_gzip_if_needed(plain.to_vec(), false);
        assert!(!was_gzip_plain);
        assert_eq!(unchanged, plain);
    }
}

#[cfg(test)]
mod model_route_tests {
    use super::handle;
    use crate::gateway::router::{Health, RequestLog};
    use crate::gateway::state::GatewayState;
    use crate::gateway::store::{NewKey, Store};
    use axum::body::{to_bytes, Bytes};
    use axum::extract::{Json, State};
    use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, Uri};
    use axum::routing::post;
    use axum::Router;
    use serde_json::Value;
    use std::sync::{Arc, Mutex, RwLock};

    fn test_peer() -> std::net::SocketAddr {
        std::net::SocketAddr::from(([127, 0, 0, 1], 9))
    }

    /// 捕获到的请求：载荷 + authorization 头。
    type CapturedAuth = Arc<Mutex<Option<(Value, String)>>>;

    async fn capture_request(
        State(captured): State<CapturedAuth>,
        headers: HeaderMap,
        Json(payload): Json<Value>,
    ) -> Json<Value> {
        let authorization = headers
            .get("authorization")
            .and_then(|value| value.to_str().ok())
            .unwrap_or_default()
            .to_string();
        *captured.lock().unwrap() = Some((payload, authorization));
        Json(serde_json::json!({"ok": true}))
    }

    async fn sse_usage_response() -> impl axum::response::IntoResponse {
        (
            [("content-type", "text/event-stream")],
            "data: {\"choices\":[],\"usage\":{\"prompt_tokens\":29,\"completion_tokens\":13}}\n\ndata: [DONE]\n\n",
        )
    }

    #[tokio::test]
    async fn exact_model_is_forwarded_without_renaming() {
        let captured = Arc::new(Mutex::new(None));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let upstream_addr = listener.local_addr().unwrap();
        let upstream = Router::new()
            .route("/v1/chat/completions", post(capture_request))
            .with_state(captured.clone());
        let server = tokio::spawn(async move { axum::serve(listener, upstream).await.unwrap() });

        let config_text = format!(
            "listen: 127.0.0.1:0\ndb_path: ':memory:'\nadmin_token: admin\nmodel_catalog: [{{id: glm-4.6, provider: provider}}]\nupstreams: [{{name: provider, base_url: 'http://{upstream_addr}', api_key: upstream-secret, models: [glm-4.6]}}]"
        );
        let config = serde_yaml::from_str(&config_text).unwrap();
        let store = Arc::new(Store::open_in_memory().unwrap());
        let (_, client_key) = store
            .create_key(NewKey {
                name: "integration-client".into(),
                daily_limit: None,
                monthly_limit: None,
                daily_token_limit: None,
                monthly_token_limit: None,
            })
            .unwrap();
        let app = GatewayState {
            cfg: Arc::new(RwLock::new(config)),
            key_seal_secret: "test-secret".into(),
            health: Arc::new(Health::default()),
            log: Arc::new(RequestLog::new(10)),
            store,
            client: reqwest::Client::new(),
            accounts: std::sync::Arc::new(crate::gateway::accounts::AccountStore::new()),
            oauth: std::sync::Arc::new(crate::gateway::oauth::OauthLogin::new()),
            model_refresh: std::sync::Arc::new(crate::gateway::state::ModelRefreshState::default()),
            events: std::sync::Arc::new(crate::gateway::state::EventLog::new(30)),
            quotas: std::sync::Arc::new(crate::gateway::quota::QuotaCache::new()),
            quota_guard: std::sync::Arc::new(crate::gateway::quota_alert::QuotaGuard::new()),
            billing_hook: None,
        };
        let mut headers = HeaderMap::new();
        headers.insert(
            "authorization",
            HeaderValue::from_str(&format!("Bearer {client_key}")).unwrap(),
        );
        headers.insert("content-type", HeaderValue::from_static("application/json"));
        let body = Bytes::from_static(
            br#"{"model":"glm-4.6","messages":[{"role":"user","content":"hello"}]}"#,
        );

        let response = handle(
            State(app),
            Method::POST,
            Uri::from_static("/v1/chat/completions"),
            headers,
            body,
            test_peer(),
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
        let response_body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        assert_eq!(
            serde_json::from_slice::<Value>(&response_body).unwrap()["ok"],
            true
        );
        let captured = captured.lock().unwrap().clone().unwrap();
        assert_eq!(captured.0["model"], "glm-4.6");
        assert_eq!(captured.0["messages"][0]["content"], "hello");
        assert_eq!(captured.1, "Bearer upstream-secret");

        server.abort();
    }

    #[tokio::test]
    async fn route_hop_rewrites_the_model_sent_upstream() {
        let captured = Arc::new(Mutex::new(None));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let upstream_addr = listener.local_addr().unwrap();
        let upstream = Router::new()
            .route("/v1/chat/completions", post(capture_request))
            .with_state(captured.clone());
        let server = tokio::spawn(async move { axum::serve(listener, upstream).await.unwrap() });

        let config_text = format!(
            "listen: 127.0.0.1:0\ndb_path: ':memory:'\nadmin_token: admin\nmodel_routes: [{{public_model: glm-4.6, upstream: provider, upstream_model: glm-real, hops: [{{upstream: provider, model: glm-real}}]}}]\nupstreams: [{{name: provider, base_url: 'http://{upstream_addr}', api_key: upstream-secret, models: [glm-4.6]}}]"
        );
        let config = serde_yaml::from_str(&config_text).unwrap();
        let store = Arc::new(Store::open_in_memory().unwrap());
        let (_, client_key) = store
            .create_key(NewKey {
                name: "hop-client".into(),
                daily_limit: None,
                monthly_limit: None,
                daily_token_limit: None,
                monthly_token_limit: None,
            })
            .unwrap();
        let app = GatewayState {
            cfg: Arc::new(RwLock::new(config)),
            key_seal_secret: "test-secret".into(),
            health: Arc::new(Health::default()),
            log: Arc::new(RequestLog::new(10)),
            store,
            client: reqwest::Client::new(),
            accounts: std::sync::Arc::new(crate::gateway::accounts::AccountStore::new()),
            oauth: std::sync::Arc::new(crate::gateway::oauth::OauthLogin::new()),
            model_refresh: std::sync::Arc::new(crate::gateway::state::ModelRefreshState::default()),
            events: std::sync::Arc::new(crate::gateway::state::EventLog::new(30)),
            quotas: std::sync::Arc::new(crate::gateway::quota::QuotaCache::new()),
            quota_guard: std::sync::Arc::new(crate::gateway::quota_alert::QuotaGuard::new()),
            billing_hook: None,
        };
        let mut headers = HeaderMap::new();
        headers.insert(
            "authorization",
            HeaderValue::from_str(&format!("Bearer {client_key}")).unwrap(),
        );
        headers.insert("content-type", HeaderValue::from_static("application/json"));

        let response = handle(
            State(app),
            Method::POST,
            Uri::from_static("/v1/chat/completions"),
            headers,
            Bytes::from_static(
                br#"{"model":"glm-4.6","messages":[{"role":"user","content":"hello"}]}"#,
            ),
            test_peer(),
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
        let captured = captured.lock().unwrap().clone().unwrap();
        assert_eq!(captured.0["model"], "glm-real");
        assert_eq!(captured.0["messages"][0]["content"], "hello");
        assert_eq!(super::rewrite_model(b"not-json", "glm-real"), b"not-json");

        server.abort();
    }

    /// 池枯形状：上游账号池分组耗尽时返回的 503。
    async fn pool_exhausted() -> (axum::http::StatusCode, Json<Value>) {
        (
            axum::http::StatusCode::SERVICE_UNAVAILABLE,
            Json(serde_json::json!({
                "error": {"code": "server_error", "message": "All available accounts exhausted"}
            })),
        )
    }

    #[tokio::test]
    async fn soft_upstream_failure_fails_over_to_next_hop() {
        let bad_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let bad_addr = bad_listener.local_addr().unwrap();
        let bad = Router::new().route("/v1/chat/completions", post(pool_exhausted));
        let bad_server = tokio::spawn(async move { axum::serve(bad_listener, bad).await.unwrap() });

        let captured: CapturedAuth = Arc::new(Mutex::new(None));
        let good_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let good_addr = good_listener.local_addr().unwrap();
        let good = Router::new()
            .route("/v1/chat/completions", post(capture_request))
            .with_state(captured.clone());
        let good_server =
            tokio::spawn(async move { axum::serve(good_listener, good).await.unwrap() });

        let config = serde_yaml::from_str(&format!(
            "listen: 127.0.0.1:0\ndb_path: ':memory:'\nadmin_token: admin\nmodel_routes: [{{public_model: gemini-x, upstream: bad, upstream_model: gemini-x, strategy: failover, hops: [{{upstream: bad, model: gemini-x}}, {{upstream: good, model: gemini-x}}]}}]\nupstreams: [{{name: bad, base_url: 'http://{bad_addr}', api_key: k1, models: [gemini-x]}}, {{name: good, base_url: 'http://{good_addr}', api_key: k2, models: [gemini-x]}}]"
        ))
        .unwrap();
        let store = Arc::new(Store::open_in_memory().unwrap());
        let (_, client_key) = store
            .create_key(NewKey {
                name: "failover-client".into(),
                daily_limit: None,
                monthly_limit: None,
                daily_token_limit: None,
                monthly_token_limit: None,
            })
            .unwrap();
        let app = GatewayState {
            cfg: Arc::new(RwLock::new(config)),
            key_seal_secret: "test-secret".into(),
            health: Arc::new(Health::default()),
            log: Arc::new(RequestLog::new(10)),
            store,
            client: reqwest::Client::new(),
            accounts: std::sync::Arc::new(crate::gateway::accounts::AccountStore::new()),
            oauth: std::sync::Arc::new(crate::gateway::oauth::OauthLogin::new()),
            model_refresh: std::sync::Arc::new(crate::gateway::state::ModelRefreshState::default()),
            events: std::sync::Arc::new(crate::gateway::state::EventLog::new(30)),
            quotas: std::sync::Arc::new(crate::gateway::quota::QuotaCache::new()),
            quota_guard: std::sync::Arc::new(crate::gateway::quota_alert::QuotaGuard::new()),
            billing_hook: None,
        };
        let mut headers = HeaderMap::new();
        headers.insert(
            "authorization",
            HeaderValue::from_str(&format!("Bearer {client_key}")).unwrap(),
        );
        headers.insert("content-type", HeaderValue::from_static("application/json"));

        let response = handle(
            State(app),
            Method::POST,
            Uri::from_static("/v1/chat/completions"),
            headers,
            Bytes::from_static(
                br#"{"model":"gemini-x","messages":[{"role":"user","content":"hello"}]}"#,
            ),
            test_peer(),
        )
        .await;
        // 首跳 503 必须换成第二跳成功，而不是把池枯错误透传给客户端。
        assert_eq!(response.status(), StatusCode::OK);
        let captured = captured.lock().unwrap().clone().unwrap();
        assert_eq!(captured.0["model"], "gemini-x");

        bad_server.abort();
        good_server.abort();
    }

    #[tokio::test]
    async fn soft_failure_replays_upstream_error_after_all_hops_fail() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let upstream_addr = listener.local_addr().unwrap();
        let upstream = Router::new().route("/v1/chat/completions", post(pool_exhausted));
        let server = tokio::spawn(async move { axum::serve(listener, upstream).await.unwrap() });

        let config = serde_yaml::from_str(&format!(
            "listen: 127.0.0.1:0\ndb_path: ':memory:'\nadmin_token: admin\nupstreams: [{{name: provider, base_url: 'http://{upstream_addr}', api_key: upstream-secret, models: [gemini-x]}}]"
        ))
        .unwrap();
        let store = Arc::new(Store::open_in_memory().unwrap());
        let (_, client_key) = store
            .create_key(NewKey {
                name: "exhausted-client".into(),
                daily_limit: None,
                monthly_limit: None,
                daily_token_limit: None,
                monthly_token_limit: None,
            })
            .unwrap();
        let app = GatewayState {
            cfg: Arc::new(RwLock::new(config)),
            key_seal_secret: "test-secret".into(),
            health: Arc::new(Health::default()),
            log: Arc::new(RequestLog::new(10)),
            store,
            client: reqwest::Client::new(),
            accounts: std::sync::Arc::new(crate::gateway::accounts::AccountStore::new()),
            oauth: std::sync::Arc::new(crate::gateway::oauth::OauthLogin::new()),
            model_refresh: std::sync::Arc::new(crate::gateway::state::ModelRefreshState::default()),
            events: std::sync::Arc::new(crate::gateway::state::EventLog::new(30)),
            quotas: std::sync::Arc::new(crate::gateway::quota::QuotaCache::new()),
            quota_guard: std::sync::Arc::new(crate::gateway::quota_alert::QuotaGuard::new()),
            billing_hook: None,
        };
        let mut headers = HeaderMap::new();
        headers.insert(
            "authorization",
            HeaderValue::from_str(&format!("Bearer {client_key}")).unwrap(),
        );
        headers.insert("content-type", HeaderValue::from_static("application/json"));

        let response = handle(
            State(app),
            Method::POST,
            Uri::from_static("/v1/chat/completions"),
            headers,
            Bytes::from_static(
                br#"{"model":"gemini-x","messages":[{"role":"user","content":"hello"}]}"#,
            ),
            test_peer(),
        )
        .await;
        // 唯一候选也 503：状态码与错误体原样回放。
        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
        let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        let value: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(
            value["error"]["message"],
            "All available accounts exhausted"
        );

        server.abort();
    }

    #[tokio::test]
    async fn streamed_token_usage_is_persisted_after_response_consumption() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let upstream_addr = listener.local_addr().unwrap();
        let upstream = Router::new().route("/v1/chat/completions", post(sse_usage_response));
        let server = tokio::spawn(async move { axum::serve(listener, upstream).await.unwrap() });

        let config = serde_yaml::from_str(&format!(
            "listen: 127.0.0.1:0\ndb_path: ':memory:'\nadmin_token: admin\nupstreams: [{{name: provider, base_url: 'http://{upstream_addr}', api_key: upstream-secret, models: [provider-model]}}]"
        ))
        .unwrap();
        let store = Arc::new(Store::open_in_memory().unwrap());
        let (_, client_key) = store
            .create_key(NewKey {
                name: "stream-client".into(),
                daily_limit: None,
                monthly_limit: None,
                daily_token_limit: None,
                monthly_token_limit: None,
            })
            .unwrap();
        let app = GatewayState {
            cfg: Arc::new(RwLock::new(config)),
            key_seal_secret: "test-secret".into(),
            health: Arc::new(Health::default()),
            log: Arc::new(RequestLog::new(10)),
            store: store.clone(),
            client: reqwest::Client::new(),
            accounts: std::sync::Arc::new(crate::gateway::accounts::AccountStore::new()),
            oauth: std::sync::Arc::new(crate::gateway::oauth::OauthLogin::new()),
            model_refresh: std::sync::Arc::new(crate::gateway::state::ModelRefreshState::default()),
            events: std::sync::Arc::new(crate::gateway::state::EventLog::new(30)),
            quotas: std::sync::Arc::new(crate::gateway::quota::QuotaCache::new()),
            quota_guard: std::sync::Arc::new(crate::gateway::quota_alert::QuotaGuard::new()),
            billing_hook: None,
        };
        let mut headers = HeaderMap::new();
        headers.insert(
            "authorization",
            HeaderValue::from_str(&format!("Bearer {client_key}")).unwrap(),
        );
        headers.insert("content-type", HeaderValue::from_static("application/json"));
        headers.insert("user-agent", HeaderValue::from_static("codex/0.167.0"));
        headers.insert("x-forwarded-for", HeaderValue::from_static("203.0.113.8"));

        let response = handle(
            State(app),
            Method::POST,
            Uri::from_static("/v1/chat/completions"),
            headers,
            Bytes::from_static(br#"{"model":"provider-model","messages":[]}"#),
            test_peer(),
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
        let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        assert!(std::str::from_utf8(&body).unwrap().contains("[DONE]"));
        assert_eq!(store.usage_totals(0).unwrap(), (1, 29, 13, 42));
        let detail = store.request_detail(1).unwrap().unwrap();
        assert_eq!(
            detail.request_body.as_deref(),
            Some(r#"{"model":"provider-model","messages":[]}"#)
        );
        let response_body = detail.response_body.unwrap();
        assert!(response_body.contains("[DONE]"));
        assert!(response_body.contains("prompt_tokens"));
        assert!(!response_body.contains("upstream-secret"));
        assert_eq!(detail.row.client_ip, "203.0.113.8");
        assert_eq!(detail.row.user_agent, "codex/0.167.0");

        server.abort();
    }

    /// 捕获到的 Anthropic 请求：载荷 + x-api-key/anthropic-version 头与路径。
    type CapturedAnthropic = Arc<Mutex<Option<(Value, String, String, String)>>>;

    async fn capture_anthropic(
        State(captured): State<CapturedAnthropic>,
        uri: Uri,
        headers: HeaderMap,
        Json(payload): Json<Value>,
    ) -> Json<Value> {
        let api_key = headers
            .get("x-api-key")
            .and_then(|value| value.to_str().ok())
            .unwrap_or_default()
            .to_string();
        let version = headers
            .get("anthropic-version")
            .and_then(|value| value.to_str().ok())
            .unwrap_or_default()
            .to_string();
        *captured.lock().unwrap() = Some((payload, api_key, version, uri.path().to_string()));
        Json(serde_json::json!({
            "id": "msg_1",
            "type": "message",
            "role": "assistant",
            "model": "glm-real",
            "content": [{"type": "text", "text": "hello"}],
            "stop_reason": "end_turn",
            "usage": {"input_tokens": 4, "output_tokens": 1}
        }))
    }

    #[tokio::test]
    async fn openai_chat_is_translated_for_an_anthropic_upstream() {
        let captured = Arc::new(Mutex::new(None));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let upstream_addr = listener.local_addr().unwrap();
        let upstream = Router::new()
            .route("/api/anthropic/v1/messages", post(capture_anthropic))
            .with_state(captured.clone());
        let server = tokio::spawn(async move { axum::serve(listener, upstream).await.unwrap() });

        let config = serde_yaml::from_str(&format!(
            "listen: 127.0.0.1:0\ndb_path: ':memory:'\nadmin_token: admin\nupstreams: [{{name: glm, base_url: 'http://{upstream_addr}/api/anthropic', api_key: upstream-secret, auth_mode: api_key, models: [glm-4.6]}}]"
        ))
        .unwrap();
        let store = Arc::new(Store::open_in_memory().unwrap());
        let (_, client_key) = store
            .create_key(NewKey {
                name: "openai-client".into(),
                daily_limit: None,
                monthly_limit: None,
                daily_token_limit: None,
                monthly_token_limit: None,
            })
            .unwrap();
        let app = GatewayState {
            cfg: Arc::new(RwLock::new(config)),
            key_seal_secret: "test-secret".into(),
            health: Arc::new(Health::default()),
            log: Arc::new(RequestLog::new(10)),
            store: store.clone(),
            client: reqwest::Client::new(),
            accounts: std::sync::Arc::new(crate::gateway::accounts::AccountStore::new()),
            oauth: std::sync::Arc::new(crate::gateway::oauth::OauthLogin::new()),
            model_refresh: std::sync::Arc::new(crate::gateway::state::ModelRefreshState::default()),
            events: std::sync::Arc::new(crate::gateway::state::EventLog::new(30)),
            quotas: std::sync::Arc::new(crate::gateway::quota::QuotaCache::new()),
            quota_guard: std::sync::Arc::new(crate::gateway::quota_alert::QuotaGuard::new()),
            billing_hook: None,
        };
        let mut headers = HeaderMap::new();
        headers.insert(
            "authorization",
            HeaderValue::from_str(&format!("Bearer {client_key}")).unwrap(),
        );
        headers.insert("content-type", HeaderValue::from_static("application/json"));
        let response = handle(
            State(app),
            Method::POST,
            Uri::from_static("/v1/chat/completions"),
            headers,
            Bytes::from_static(
                br#"{"model":"glm-4.6","messages":[{"role":"user","content":"hello"}]}"#,
            ),
            test_peer(),
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
        let response_body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        let response_json: Value = serde_json::from_slice(&response_body).unwrap();
        assert_eq!(response_json["choices"][0]["message"]["content"], "hello");
        assert_eq!(response_json["model"], "glm-4.6");
        assert_eq!(response_json["usage"]["total_tokens"], 5);
        let captured = captured.lock().unwrap().clone().unwrap();
        assert_eq!(captured.3, "/api/anthropic/v1/messages");
        assert_eq!(captured.1, "upstream-secret");
        assert_eq!(captured.2, "2023-06-01");
        assert_eq!(captured.0["model"], "glm-4.6");
        assert_eq!(captured.0["messages"][0]["content"][0]["text"], "hello");
        assert_eq!(captured.0["max_tokens"], 4096);
        assert_eq!(store.usage_totals(0).unwrap(), (1, 4, 1, 5));

        server.abort();
    }

    use axum::response::IntoResponse;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[derive(Clone)]
    struct Scripted {
        hits: Arc<AtomicUsize>,
        status: StatusCode,
        body: String,
    }

    async fn scripted(State(script): State<Scripted>) -> impl IntoResponse {
        script.hits.fetch_add(1, Ordering::SeqCst);
        (
            script.status,
            [("content-type", "application/json")],
            script.body,
        )
    }

    async fn ok_chat(State(hits): State<Arc<AtomicUsize>>) -> Json<Value> {
        hits.fetch_add(1, Ordering::SeqCst);
        Json(serde_json::json!({"ok": true}))
    }

    async fn spawn_script(
        status: StatusCode,
        body: &str,
    ) -> (String, Arc<AtomicUsize>, tokio::task::JoinHandle<()>) {
        let hits = Arc::new(AtomicUsize::new(0));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let upstream = Router::new().route(
            "/v1/chat/completions",
            post(scripted).with_state(Scripted {
                hits: hits.clone(),
                status,
                body: body.to_string(),
            }),
        );
        let server = tokio::spawn(async move { axum::serve(listener, upstream).await.unwrap() });
        (format!("http://{addr}"), hits, server)
    }

    fn app_for(upstreams: &str) -> (GatewayState, String) {
        let config = serde_yaml::from_str(&format!(
            "listen: 127.0.0.1:0\ndb_path: ':memory:'\nadmin_token: admin\nupstreams: [{upstreams}]"
        ))
        .unwrap();
        let store = Arc::new(Store::open_in_memory().unwrap());
        let (_, client_key) = store
            .create_key(NewKey {
                name: "hold-client".into(),
                daily_limit: None,
                monthly_limit: None,
                daily_token_limit: None,
                monthly_token_limit: None,
            })
            .unwrap();
        let app = GatewayState {
            cfg: Arc::new(RwLock::new(config)),
            key_seal_secret: "test-secret".into(),
            health: Arc::new(Health::default()),
            log: Arc::new(RequestLog::new(10)),
            store,
            client: reqwest::Client::new(),
            accounts: std::sync::Arc::new(crate::gateway::accounts::AccountStore::new()),
            oauth: std::sync::Arc::new(crate::gateway::oauth::OauthLogin::new()),
            model_refresh: std::sync::Arc::new(crate::gateway::state::ModelRefreshState::default()),
            events: std::sync::Arc::new(crate::gateway::state::EventLog::new(30)),
            quotas: std::sync::Arc::new(crate::gateway::quota::QuotaCache::new()),
            quota_guard: std::sync::Arc::new(crate::gateway::quota_alert::QuotaGuard::new()),
            billing_hook: None,
        };
        (app, client_key)
    }

    async fn chat(app: GatewayState, client_key: &str) -> (StatusCode, Value) {
        let mut headers = HeaderMap::new();
        headers.insert(
            "authorization",
            HeaderValue::from_str(&format!("Bearer {client_key}")).unwrap(),
        );
        headers.insert("content-type", HeaderValue::from_static("application/json"));
        let response = handle(
            State(app),
            Method::POST,
            Uri::from_static("/v1/chat/completions"),
            headers,
            Bytes::from_static(
                br#"{"model":"gemini-2.5-flash","messages":[{"role":"user","content":"hello"}]}"#,
            ),
            test_peer(),
        )
        .await;
        let status = response.status();
        let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        let json = serde_json::from_slice(&body).unwrap_or(Value::Null);
        (status, json)
    }

    #[tokio::test]
    async fn vendor_ban_stops_the_upstream_until_the_hold_ends() {
        let (base, hits, server) = spawn_script(
            StatusCode::FORBIDDEN,
            r#"{"error":{"code":403,"message":"The caller does not have permission","status":"PERMISSION_DENIED"}}"#,
        )
        .await;
        let (app, key) = app_for(&format!(
            "{{name: gemini, base_url: '{base}', api_key: upstream-secret, models: [gemini-2.5-flash]}}"
        ));
        let (status, body) = chat(app.clone(), &key).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        assert_eq!(body["error"]["status"], "PERMISSION_DENIED");
        assert_eq!(app.health.active_hold("gemini"), Some(403));

        let (status, body) = chat(app, &key).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        assert_eq!(
            body["error"]["message"],
            "upstream stopped after the vendor rejected the credential"
        );
        assert_eq!(hits.load(Ordering::SeqCst), 1);
        server.abort();
    }

    #[tokio::test]
    async fn quota_exhaustion_stops_the_upstream() {
        let (base, hits, server) = spawn_script(
            StatusCode::TOO_MANY_REQUESTS,
            r#"{"error":{"code":429,"message":"You exceeded your current quota","status":"RESOURCE_EXHAUSTED"}}"#,
        )
        .await;
        let (app, key) = app_for(&format!(
            "{{name: gemini, base_url: '{base}', api_key: upstream-secret, models: [gemini-2.5-flash]}}"
        ));
        let (status, _) = chat(app.clone(), &key).await;
        assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
        let (status, body) = chat(app.clone(), &key).await;
        assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
        assert_eq!(
            body["error"]["message"],
            "upstream stopped after quota exhaustion"
        );
        assert_eq!(hits.load(Ordering::SeqCst), 1);
        assert_eq!(app.health.active_hold("gemini"), Some(429));
        server.abort();
    }

    #[tokio::test]
    async fn safety_block_and_plain_rate_limit_keep_calling() {
        let (safety_base, safety_hits, safety_server) = spawn_script(
            StatusCode::FORBIDDEN,
            r#"{"error":{"message":"The prompt was blocked by safety filters"}}"#,
        )
        .await;
        let (app, key) = app_for(&format!(
            "{{name: gemini, base_url: '{safety_base}', api_key: upstream-secret, models: [gemini-2.5-flash]}}"
        ));
        assert_eq!(chat(app.clone(), &key).await.0, StatusCode::FORBIDDEN);
        assert_eq!(chat(app.clone(), &key).await.0, StatusCode::FORBIDDEN);
        assert_eq!(safety_hits.load(Ordering::SeqCst), 2);
        assert_eq!(app.health.active_hold("gemini"), None);
        safety_server.abort();

        let (limit_base, limit_hits, limit_server) = spawn_script(
            StatusCode::TOO_MANY_REQUESTS,
            r#"{"error":{"message":"Rate limit exceeded"}}"#,
        )
        .await;
        let (app, key) = app_for(&format!(
            "{{name: gemini, base_url: '{limit_base}', api_key: upstream-secret, models: [gemini-2.5-flash]}}"
        ));
        assert_eq!(chat(app.clone(), &key).await.0, StatusCode::BAD_GATEWAY);
        assert_eq!(chat(app.clone(), &key).await.0, StatusCode::BAD_GATEWAY);
        assert_eq!(limit_hits.load(Ordering::SeqCst), 2);
        assert_eq!(app.health.active_hold("gemini"), None);
        limit_server.abort();
    }

    #[tokio::test]
    async fn banned_upstream_is_asked_once_then_the_backup_serves() {
        let (banned_base, banned_hits, banned_server) = spawn_script(
            StatusCode::FORBIDDEN,
            r#"{"error":{"message":"Your account has been disabled"}}"#,
        )
        .await;
        let backup_hits = Arc::new(AtomicUsize::new(0));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let backup_addr = listener.local_addr().unwrap();
        let backup = Router::new()
            .route("/v1/chat/completions", post(ok_chat))
            .with_state(backup_hits.clone());
        let backup_server =
            tokio::spawn(async move { axum::serve(listener, backup).await.unwrap() });
        let (app, key) = app_for(&format!(
            "{{name: gemini, base_url: '{banned_base}', api_key: upstream-secret, models: [gemini-2.5-flash]}}, {{name: backup, base_url: 'http://{backup_addr}', api_key: upstream-secret, models: [gemini-2.5-flash]}}"
        ));

        let (status, body) = chat(app.clone(), &key).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["ok"], true);
        let (status, _) = chat(app.clone(), &key).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(banned_hits.load(Ordering::SeqCst), 1);
        assert_eq!(backup_hits.load(Ordering::SeqCst), 2);
        assert_eq!(app.health.active_hold("gemini"), Some(403));
        assert_eq!(app.health.active_hold("backup"), None);
        banned_server.abort();
        backup_server.abort();
    }

    #[tokio::test]
    async fn grok_credential_uses_the_file_token_and_cli_headers() {
        let captured = Arc::new(Mutex::new(Vec::new()));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let upstream_addr = listener.local_addr().unwrap();
        let seen = captured.clone();
        let upstream = Router::new().route(
            "/v1/chat/completions",
            post(move |headers: HeaderMap| {
                let seen = seen.clone();
                async move {
                    let mut pairs = Vec::new();
                    for name in [
                        "authorization",
                        "user-agent",
                        "x-xai-token-auth",
                        "x-grok-client-version",
                        "x-grok-cli-version",
                        "x-grok-client-surface",
                    ] {
                        if let Some(value) = headers.get(name).and_then(|item| item.to_str().ok()) {
                            pairs.push((name.to_string(), value.to_string()));
                        }
                    }
                    *seen.lock().unwrap() = pairs;
                    Json(serde_json::json!({"ok": true}))
                }
            }),
        );
        let server = tokio::spawn(async move { axum::serve(listener, upstream).await.unwrap() });
        let dir = std::env::temp_dir().join(format!("astmora-proxy-grok-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let cred = dir.join("auth.json");
        std::fs::write(
            &cred,
            r#"{"key":"file-access-token","refresh_token":"file-refresh","expires_at":4102444800}"#,
        )
        .unwrap();
        let cred_path = cred.to_string_lossy().replace('\'', "");
        let (app, key) = app_for(&format!(
            "{{name: grok, base_url: 'http://{upstream_addr}', generic_url: 'http://{upstream_addr}', api_key: '', credential: '{cred_path}', header_profile: grok_cli, models: [grok-4.7]}}"
        ));
        let mut headers = HeaderMap::new();
        headers.insert(
            "authorization",
            HeaderValue::from_str(&format!("Bearer {key}")).unwrap(),
        );
        headers.insert("content-type", HeaderValue::from_static("application/json"));
        let response = handle(
            State(app),
            Method::POST,
            Uri::from_static("/v1/chat/completions"),
            headers,
            Bytes::from_static(
                br#"{"model":"grok-4.7","messages":[{"role":"user","content":"hello"}]}"#,
            ),
            test_peer(),
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
        let pairs = captured.lock().unwrap().clone();
        let header = |name: &str| {
            pairs
                .iter()
                .find(|(key, _)| key == name)
                .map(|(_, value)| value.clone())
                .unwrap_or_default()
        };
        assert_eq!(header("authorization"), "Bearer file-access-token");
        assert!(header("user-agent").starts_with("grok-cli/"));
        assert_eq!(header("x-xai-token-auth"), "xai-grok-cli");
        assert_eq!(header("x-grok-client-surface"), "grok-cli");
        assert!(!header("x-grok-client-version").is_empty());
        assert_eq!(
            header("x-grok-cli-version"),
            header("x-grok-client-version")
        );
        server.abort();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn browser_profile_overrides_the_client_user_agent() {
        let captured = Arc::new(Mutex::new(Vec::new()));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let upstream_addr = listener.local_addr().unwrap();
        let seen = captured.clone();
        let upstream = Router::new().route(
            "/v1/responses",
            post(move |headers: HeaderMap| {
                let seen = seen.clone();
                async move {
                    let mut pairs = Vec::new();
                    for name in ["authorization", "user-agent"] {
                        if let Some(value) = headers.get(name).and_then(|item| item.to_str().ok()) {
                            pairs.push((name.to_string(), value.to_string()));
                        }
                    }
                    *seen.lock().unwrap() = pairs;
                    Json(serde_json::json!({"ok": true}))
                }
            }),
        );
        let server = tokio::spawn(async move { axum::serve(listener, upstream).await.unwrap() });
        let (app, key) = app_for(&format!(
            "{{name: cloudflare, base_url: 'http://{upstream_addr}', responses_url: 'http://{upstream_addr}', api_key: upstream-secret, header_profile: browser, models: [cloudflare-model]}}"
        ));
        let mut headers = HeaderMap::new();
        headers.insert(
            "authorization",
            HeaderValue::from_str(&format!("Bearer {key}")).unwrap(),
        );
        headers.insert("content-type", HeaderValue::from_static("application/json"));
        headers.insert("user-agent", HeaderValue::from_static("Python-urllib/3.14"));
        let response = handle(
            State(app),
            Method::POST,
            Uri::from_static("/v1/responses"),
            headers,
            Bytes::from_static(br#"{"model":"cloudflare-model","input":"hello"}"#),
            test_peer(),
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
        let pairs = captured.lock().unwrap().clone();
        let header = |name: &str| {
            pairs
                .iter()
                .find(|(key, _)| key == name)
                .map(|(_, value)| value.clone())
                .unwrap_or_default()
        };
        assert_eq!(header("authorization"), "Bearer upstream-secret");
        assert_eq!(header("user-agent"), "astmora-router/0.1");
        server.abort();
    }

    #[test]
    fn codex_drops_the_v1_prefix() {
        assert_eq!(super::strip_codex_v1("/v1/responses"), "/responses");
        assert_eq!(
            super::strip_codex_v1("/v1/responses?stream=true"),
            "/responses?stream=true"
        );
        assert_eq!(super::strip_codex_v1("/responses"), "/responses");
    }

    #[tokio::test]
    async fn codex_credential_sends_the_account_header_to_responses() {
        let captured = Arc::new(Mutex::new(Vec::new()));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let upstream_addr = listener.local_addr().unwrap();
        let seen = captured.clone();
        let upstream = Router::new().route(
            "/responses",
            post(move |headers: HeaderMap| {
                let seen = seen.clone();
                async move {
                    let mut pairs = Vec::new();
                    for name in ["authorization", "originator", "chatgpt-account-id"] {
                        if let Some(value) = headers.get(name).and_then(|item| item.to_str().ok()) {
                            pairs.push((name.to_string(), value.to_string()));
                        }
                    }
                    *seen.lock().unwrap() = pairs;
                    Json(serde_json::json!({"ok": true}))
                }
            }),
        );
        let server = tokio::spawn(async move { axum::serve(listener, upstream).await.unwrap() });
        let dir = std::env::temp_dir().join(format!("astmora-proxy-codex-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let cred = dir.join("auth.json");
        std::fs::write(
            &cred,
            r#"{"auth_mode":"chatgpt","tokens":{"access_token":"codex-access","refresh_token":"codex-refresh","account_id":"acct_123","expires_at":4102444800}}"#,
        )
        .unwrap();
        let cred_path = cred.to_string_lossy().replace('\'', "");
        let (app, key) = app_for(&format!(
            "{{name: codex, base_url: 'http://{upstream_addr}', responses_url: 'http://{upstream_addr}', api_key: '', credential: '{cred_path}', header_profile: openai_codex, models: [gpt-test]}}"
        ));
        let mut headers = HeaderMap::new();
        headers.insert(
            "authorization",
            HeaderValue::from_str(&format!("Bearer {key}")).unwrap(),
        );
        headers.insert("content-type", HeaderValue::from_static("application/json"));
        let response = handle(
            State(app),
            Method::POST,
            Uri::from_static("/v1/responses"),
            headers,
            Bytes::from_static(br#"{"model":"gpt-test","input":"hello"}"#),
            test_peer(),
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
        let pairs = captured.lock().unwrap().clone();
        let header = |name: &str| {
            pairs
                .iter()
                .find(|(key, _)| key == name)
                .map(|(_, value)| value.clone())
                .unwrap_or_default()
        };
        assert_eq!(header("authorization"), "Bearer codex-access");
        assert_eq!(header("originator"), "codex_cli_rs");
        assert_eq!(header("chatgpt-account-id"), "acct_123");
        server.abort();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn unknown_model_triggers_on_demand_refresh_and_succeeds_immediately() {
        let model_hits = Arc::new(AtomicUsize::new(0));
        let hits_for_route = Arc::clone(&model_hits);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let upstream_addr = listener.local_addr().unwrap();
        let upstream = axum::Router::new()
            .route(
                "/v1/models",
                axum::routing::get(move || {
                    let hits = Arc::clone(&hits_for_route);
                    async move {
                        hits.fetch_add(1, Ordering::SeqCst);
                        Json(serde_json::json!({
                            "data": [{"id": "glm-4.6"}, {"id": "brand-new-model"}]
                        }))
                    }
                }),
            )
            .route(
                "/v1/chat/completions",
                axum::routing::post(|Json(payload): Json<Value>| async move {
                    Json(serde_json::json!({
                        "id": "chatcmpl-fresh",
                        "model": payload["model"],
                        "choices": [{"index": 0, "message": {"role": "assistant", "content": "ok"}, "finish_reason": "stop"}]
                    }))
                }),
            );
        let server = tokio::spawn(async move { axum::serve(listener, upstream).await.unwrap() });

        let (app, key) = app_for(&format!(
            "{{name: dynamic, base_url: 'http://{upstream_addr}/v1', api_key: secret, models: [glm-4.6]}}"
        ));
        app.store
            .save_engine_config(&app.cfg.read().unwrap())
            .unwrap();

        let make_headers = || {
            let mut headers = HeaderMap::new();
            headers.insert(
                "authorization",
                HeaderValue::from_str(&format!("Bearer {key}")).unwrap(),
            );
            headers.insert("content-type", HeaderValue::from_static("application/json"));
            headers
        };

        // 1) 请求上游刚上架的 brand-new-model：首次未命中立即触发按需扫描并直接转发成功
        let response = handle(
            State(app.clone()),
            Method::POST,
            Uri::from_static("/v1/chat/completions"),
            make_headers(),
            Bytes::from_static(
                br#"{"model":"brand-new-model","messages":[{"role":"user","content":"hi"}]}"#,
            ),
            test_peer(),
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(model_hits.load(Ordering::SeqCst), 1);

        // 2) 紧接着请求真正不存在的模型：命中 15 秒冷却，不会再次扫上游 /v1/models
        let missing = handle(
            State(app.clone()),
            Method::POST,
            Uri::from_static("/v1/chat/completions"),
            make_headers(),
            Bytes::from_static(
                br#"{"model":"still-missing","messages":[{"role":"user","content":"hi"}]}"#,
            ),
            test_peer(),
        )
        .await;
        assert_eq!(missing.status(), StatusCode::NOT_FOUND);
        assert_eq!(model_hits.load(Ordering::SeqCst), 1);

        server.abort();
    }
}
