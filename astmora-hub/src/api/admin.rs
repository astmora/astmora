use std::{
    collections::{HashMap, HashSet},
    io::Write as _,
    sync::OnceLock,
};

use astmora_mesh::proto::HubBellEvent;
use axum::{
    extract::{Path, Query, State},
    http::{header, HeaderMap, HeaderName, HeaderValue, StatusCode},
    response::{Html, IntoResponse, Response},
    Json,
};
use chrono::Utc;
use flate2::{write::GzEncoder, Compression};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::{
    http::{ApiError, AppState, ClientIp},
    api::mesh_groups::{notify_mesh_group_changed, verify_hub_admin_key},
    store::AdminRelayView,
};

include!(concat!(env!("OUT_DIR"), "/embedded_admin_dist.rs"));

const ADMIN_CSP: &str = "default-src 'self'; script-src 'self' 'unsafe-inline'; style-src 'self' 'unsafe-inline'; img-src 'self' data: blob:; font-src 'self' data:; media-src 'self' blob:; connect-src 'self' ws: wss:; object-src 'none'; base-uri 'self'; frame-ancestors 'none'";
const ADMIN_PERMISSIONS_POLICY: &str =
    "geolocation=(), microphone=(), camera=(), payment=(), usb=()";

fn lookup_embedded_asset(rel: &str) -> Option<&'static [u8]> {
    let clean = rel.trim_start_matches('/');
    EMBEDDED_ADMIN_DIST
        .iter()
        .find_map(|(path, bytes)| (*path == clean).then_some(*bytes))
}

fn accepts_gzip(headers: &HeaderMap) -> bool {
    headers
        .get(header::ACCEPT_ENCODING)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|raw| {
            raw.split(',').any(|part| {
                let enc = part.split(';').next().unwrap_or("").trim();
                enc.eq_ignore_ascii_case("gzip") && !part.contains("q=0")
            })
        })
}

fn is_compressible_mime(content_type: &str) -> bool {
    content_type.starts_with("text/")
        || content_type.starts_with("application/javascript")
        || content_type.starts_with("application/json")
        || content_type.starts_with("image/svg+xml")
}

fn lookup_embedded_gzip(rel: &str) -> Option<&'static [u8]> {
    static GZIP_CACHE: OnceLock<HashMap<&'static str, Vec<u8>>> = OnceLock::new();
    let cache = GZIP_CACHE.get_or_init(|| {
        let mut map = HashMap::with_capacity(EMBEDDED_ADMIN_DIST.len());
        for (path, bytes) in EMBEDDED_ADMIN_DIST {
            if bytes.len() < 256 || !is_compressible_mime(mime_type_for_path(path)) {
                continue;
            }
            let mut enc = GzEncoder::new(Vec::with_capacity(bytes.len() / 3), Compression::best());
            if enc.write_all(bytes).is_ok() {
                if let Ok(compressed) = enc.finish() {
                    if compressed.len() < bytes.len() {
                        map.insert(*path, compressed);
                    }
                }
            }
        }
        map
    });
    let clean = rel.trim_start_matches('/');
    cache.get(clean).map(Vec::as_slice)
}

fn attach_security_headers(resp: &mut Response, include_csp: bool) {
    let headers = resp.headers_mut();
    headers.insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    headers.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    headers.insert(
        HeaderName::from_static("permissions-policy"),
        HeaderValue::from_static(ADMIN_PERMISSIONS_POLICY),
    );
    if include_csp {
        headers.insert(
            header::CONTENT_SECURITY_POLICY,
            HeaderValue::from_static(ADMIN_CSP),
        );
    }
}

fn build_embedded_response(
    req_headers: &HeaderMap,
    rel: &str,
    bytes: &'static [u8],
    content_type: &'static str,
    cache: &'static str,
    include_csp: bool,
) -> Response {
    let compressible = is_compressible_mime(content_type);
    let mut resp = if compressible && accepts_gzip(req_headers) {
        if let Some(gz) = lookup_embedded_gzip(rel) {
            (
                StatusCode::OK,
                [
                    (header::CONTENT_TYPE, content_type),
                    (header::CACHE_CONTROL, cache),
                    (header::CONTENT_ENCODING, "gzip"),
                    (header::VARY, "Accept-Encoding"),
                ],
                gz,
            )
                .into_response()
        } else {
            (
                StatusCode::OK,
                [
                    (header::CONTENT_TYPE, content_type),
                    (header::CACHE_CONTROL, cache),
                ],
                bytes,
            )
                .into_response()
        }
    } else if compressible {
        (
            StatusCode::OK,
            [
                (header::CONTENT_TYPE, content_type),
                (header::CACHE_CONTROL, cache),
                (header::VARY, "Accept-Encoding"),
            ],
            bytes,
        )
            .into_response()
    } else {
        (
            StatusCode::OK,
            [
                (header::CONTENT_TYPE, content_type),
                (header::CACHE_CONTROL, cache),
            ],
            bytes,
        )
            .into_response()
    };
    attach_security_headers(&mut resp, include_csp);
    resp
}

fn mime_type_for_path(path: &str) -> &'static str {
    let lower = path.to_ascii_lowercase();
    if lower.ends_with(".html") {
        "text/html; charset=utf-8"
    } else if lower.ends_with(".js") || lower.ends_with(".mjs") {
        "application/javascript; charset=utf-8"
    } else if lower.ends_with(".css") {
        "text/css; charset=utf-8"
    } else if lower.ends_with(".svg") {
        "image/svg+xml"
    } else if lower.ends_with(".png") {
        "image/png"
    } else if lower.ends_with(".jpg") || lower.ends_with(".jpeg") {
        "image/jpeg"
    } else if lower.ends_with(".ico") {
        "image/x-icon"
    } else if lower.ends_with(".woff2") {
        "font/woff2"
    } else if lower.ends_with(".woff") {
        "font/woff"
    } else if lower.ends_with(".json") {
        "application/json; charset=utf-8"
    } else {
        "application/octet-stream"
    }
}

fn render_admin_index(req_headers: &HeaderMap) -> Response {
    if let Some(bytes) = lookup_embedded_asset("index.html") {
        return build_embedded_response(
            req_headers,
            "index.html",
            bytes,
            "text/html; charset=utf-8",
            "no-store",
            true,
        );
    }
    let mut resp = (
        StatusCode::SERVICE_UNAVAILABLE,
        [
            (header::CONTENT_TYPE, "text/html; charset=utf-8"),
            (header::CACHE_CONTROL, "no-store"),
        ],
        Html("<!doctype html><meta charset=\"utf-8\"><title>Astmora Hub 管理控制台</title><p>Astmora Hub Web UI 尚未构建，请运行 <code>cd astmora-hub/web && pnpm run build</code> 后重新编译 astmora-hub。</p>"),
    )
        .into_response();
    attach_security_headers(&mut resp, true);
    resp
}

/// Serves `GET /robots.txt` to prevent search engines from indexing control plane endpoints.
pub async fn serve_robots_txt() -> Response {
    (
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, "text/plain; charset=utf-8"),
            (header::CACHE_CONTROL, "public, max-age=86400"),
        ],
        "User-agent: *\nDisallow: /\n",
    )
        .into_response()
}

/// Serves the embedded React + Vite + Tailwind Astmora Hub Portal / Admin Console (`/`, `/admin`, `/remote`).
/// The static bundle contains zero secrets; all data APIs require authentication.
pub async fn serve_admin_ui(headers: HeaderMap) -> Response {
    render_admin_index(&headers)
}

/// Serves hashed static assets under `/admin/*` with pre-compressed gzip and SPA fallback to `index.html`.
pub async fn serve_admin_asset(headers: HeaderMap, Path(rel_path): Path<String>) -> Response {
    let trimmed = rel_path.trim_start_matches('/');
    if trimmed.is_empty() || trimmed.contains("..") {
        return render_admin_index(&headers);
    }
    if let Some(bytes) = lookup_embedded_asset(trimmed) {
        let content_type = mime_type_for_path(trimmed);
        let cache = if trimmed.starts_with("assets/") {
            "public, max-age=31536000, immutable"
        } else if trimmed.ends_with(".svg")
            || trimmed.ends_with(".ico")
            || trimmed.ends_with(".png")
            || trimmed.ends_with(".woff2")
        {
            "public, max-age=86400"
        } else {
            "no-store"
        };
        return build_embedded_response(
            &headers,
            trimmed,
            bytes,
            content_type,
            cache,
            trimmed.ends_with(".html"),
        );
    }
    if trimmed.starts_with("assets/") || trimmed.contains('.') {
        return StatusCode::NOT_FOUND.into_response();
    }
    render_admin_index(&headers)
}

fn verify_admin_access(
    state: &AppState,
    headers: &HeaderMap,
    client_ip: &str,
) -> Result<(), ApiError> {
    verify_hub_admin_key(state, headers, client_ip)
}

fn notify_relays_changed_nodes(state: &AppState, reason: &str, targets: &[String]) {
    let mut seen = HashSet::new();
    for nid in targets {
        if seen.insert(nid.as_str()) {
            state.bell_hub.notify_node(
                nid,
                HubBellEvent::RelaysChanged {
                    reason: reason.to_owned(),
                },
            );
        }
    }
}

pub async fn admin_overview(
    State(state): State<AppState>,
    ClientIp(client_ip): ClientIp,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    verify_admin_access(&state, &headers, &client_ip)?;
    let now = Utc::now();
    let stats = state.store.admin_overview_stats(now).await?;
    let billing = crate::api::billing::resolve_billing_config(&state).await;
    let hubnet = state
        .store
        .get_hubnet_config(&state.default_hubnet)
        .await
        .unwrap_or_else(|_| state.default_hubnet.clone());
    let (gateway_upstreams_count, gateway_models_count) = state
        .gateway
        .cfg
        .read()
        .map(|cfg| {
            let upstreams = cfg.upstreams.len();
            let mut models = HashSet::new();
            for u in &cfg.upstreams {
                if u.enabled {
                    for m in &u.models {
                        models.insert(m.as_str());
                    }
                }
            }
            (upstreams, models.len())
        })
        .unwrap_or((0, 0));

    Ok(Json(json!({
        "server_time": now.to_rfc3339(),
        "hub": {
            "public_hub_url": state.public_hub_url,
            "public_domain_base": state.public_domain_base,
            "relay_url": state.relay_url,
            "relay_quic_port": state.relay_quic_port,
            "allow_register": state.allow_register,
            "allow_anonymous_enroll": state.allow_anonymous_enroll,
            "addr_ttl_secs": state.addr_ttl_secs,
            "edition": billing.edition,
            "billing": billing,
            "hubnet": hubnet,
            "auth_providers": {
                "password": true,
                "email_code": state.mailer.is_configured(),
                "google": state.oauth.google_enabled(),
                "github": state.oauth.github_enabled(),
                "require_email_register": state.require_email_register,
            },
        },
        "stats": {
            "total_accounts": stats.total_accounts,
            "registered_accounts": stats.registered_accounts,
            "disabled_accounts": stats.disabled_accounts,
            "paid_accounts": stats.paid_accounts,
            "total_devices": stats.total_devices,
            "online_devices": stats.online_devices,
            "revoked_devices": stats.revoked_devices,
            "exit_nodes_online": stats.exit_nodes_online,
            "exit_nodes_total": stats.exit_nodes_total,
            "total_groups": stats.total_groups,
            "edge_relays_online": stats.edge_relays_online,
            "edge_relays_total": stats.edge_relays_total,
            "total_relays_online": stats.edge_relays_online + 1,
            "active_control_sessions": stats.active_control_sessions,
            "domain_routes_total": stats.domain_routes_total,
            "domain_routes_enabled": stats.domain_routes_enabled,
            "pending_market_apps": stats.pending_market_apps,
            "total_market_apps": stats.total_market_apps,
            "pending_store_packages": stats.pending_store_packages,
            "total_store_packages": stats.total_store_packages,
            "audit_logs_total": stats.audit_logs_total,
            "gateway_upstreams_count": gateway_upstreams_count,
            "gateway_models_count": gateway_models_count,
        }
    })))
}

pub async fn admin_list_accounts(
    State(state): State<AppState>,
    ClientIp(client_ip): ClientIp,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    verify_admin_access(&state, &headers, &client_ip)?;
    let accounts = state.store.admin_list_accounts(Utc::now()).await?;
    Ok(Json(json!({ "accounts": accounts })))
}

#[derive(Debug, Deserialize)]
pub struct AdminDisableAccountRequest {
    pub disabled: bool,
}

pub async fn admin_set_account_disabled(
    State(state): State<AppState>,
    Path(account_id): Path<String>,
    ClientIp(client_ip): ClientIp,
    headers: HeaderMap,
    Json(body): Json<AdminDisableAccountRequest>,
) -> Result<Json<Value>, ApiError> {
    verify_admin_access(&state, &headers, &client_ip)?;
    let now = Utc::now();
    let (account, affected_nodes) = state
        .store
        .admin_set_account_disabled(&account_id, body.disabled, now)
        .await?;
    let action = if body.disabled {
        "admin_disable_account"
    } else {
        "admin_enable_account"
    };
    let _ = state
        .store
        .write_audit_log(
            None,
            action,
            &account.id,
            json!({ "handle": account.handle, "disabled": body.disabled }),
        )
        .await;
    if body.disabled {
        for nid in &affected_nodes {
            state.bell_hub.notify_node(
                nid,
                HubBellEvent::MeshGroupChanged {
                    group_id: account.default_group_id.clone().unwrap_or_default(),
                    reason: "account_disabled".into(),
                },
            );
            state.bell_hub.disconnect_node(nid);
        }
    }
    Ok(Json(json!({ "ok": true, "account": account })))
}

pub async fn admin_list_devices(
    State(state): State<AppState>,
    ClientIp(client_ip): ClientIp,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    verify_admin_access(&state, &headers, &client_ip)?;
    let devices = state.store.admin_list_devices(Utc::now()).await?;
    Ok(Json(json!({ "devices": devices })))
}

pub async fn admin_revoke_device(
    State(state): State<AppState>,
    Path(node_id): Path<String>,
    ClientIp(client_ip): ClientIp,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    verify_admin_access(&state, &headers, &client_ip)?;
    let now = Utc::now();
    let (relay_peers, was_relay) = state.store.admin_revoke_device(&node_id, now).await?;
    let _ = state
        .store
        .write_audit_log(
            None,
            "admin_revoke_device",
            &node_id,
            json!({ "was_relay": was_relay }),
        )
        .await;
    state.bell_hub.broadcast_revocation(&node_id);
    if was_relay {
        notify_relays_changed_nodes(&state, "relay_removed", &relay_peers);
    }
    Ok(Json(json!({ "ok": true, "node_id": node_id, "revoked": true })))
}

pub async fn admin_restore_device(
    State(state): State<AppState>,
    Path(node_id): Path<String>,
    ClientIp(client_ip): ClientIp,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    verify_admin_access(&state, &headers, &client_ip)?;
    state.store.admin_restore_device(&node_id).await?;
    let _ = state
        .store
        .write_audit_log(None, "admin_restore_device", &node_id, json!({}))
        .await;
    Ok(Json(json!({ "ok": true, "node_id": node_id, "revoked": false })))
}

pub async fn admin_delete_device(
    State(state): State<AppState>,
    Path(node_id): Path<String>,
    ClientIp(client_ip): ClientIp,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    verify_admin_access(&state, &headers, &client_ip)?;
    let (affected_groups, relay_peers) = state.store.admin_delete_device(&node_id).await?;
    let _ = state
        .store
        .write_audit_log(None, "admin_delete_device", &node_id, json!({}))
        .await;
    state.bell_hub.broadcast_revocation(&node_id);
    for (gid, members) in affected_groups {
        notify_mesh_group_changed(&state, &gid, "member_removed", &members);
    }
    if !relay_peers.is_empty() {
        notify_relays_changed_nodes(&state, "relay_removed", &relay_peers);
    }
    Ok(Json(json!({ "ok": true, "node_id": node_id, "deleted": true })))
}

#[derive(Debug, Deserialize)]
pub struct AdminRenameDeviceBody {
    pub name: String,
}

pub async fn admin_rename_device(
    State(state): State<AppState>,
    Path(node_id): Path<String>,
    ClientIp(client_ip): ClientIp,
    headers: HeaderMap,
    Json(body): Json<AdminRenameDeviceBody>,
) -> Result<Json<Value>, ApiError> {
    verify_admin_access(&state, &headers, &client_ip)?;
    let clean = body.name.trim();
    if clean.is_empty() {
        return Err(ApiError::new(StatusCode::BAD_REQUEST, "设备名称不能为空"));
    }
    if clean.chars().count() > 64 {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "设备名称长度不能超过 64 个字符",
        ));
    }
    if clean.chars().any(char::is_control) {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "设备名称不能包含控制字符",
        ));
    }
    let updated = state
        .store
        .update_device_metadata(&node_id, Some(clean.to_owned()), None)
        .await?;
    let _ = state
        .store
        .write_audit_log(
            None,
            "admin_rename_device",
            &updated.node_id,
            json!({ "name": updated.name }),
        )
        .await;
    let mut notify_targets = vec![updated.node_id.clone()];
    if let Ok(devs) = state.store.admin_list_devices(Utc::now()).await {
        for d in devs {
            if d.online && d.revoked_at.is_none() {
                notify_targets.push(d.node_id);
            }
        }
    }
    notify_mesh_group_changed(&state, "", "device_renamed", &notify_targets);
    Ok(Json(json!({
        "ok": true,
        "node_id": updated.node_id,
        "name": updated.name,
    })))
}

pub async fn admin_set_device_mesh_ip(
    State(state): State<AppState>,
    Path(node_id): Path<String>,
    ClientIp(client_ip): ClientIp,
    headers: HeaderMap,
    Json(body): Json<astmora_mesh::proto::SetDeviceMeshIpRequest>,
) -> Result<Json<Value>, ApiError> {
    verify_admin_access(&state, &headers, &client_ip)?;
    let (updated, swapped) = state
        .store
        .set_device_mesh_ip(&node_id, &body.mesh_ip, body.swap, None)
        .await?;
    let _ = state
        .store
        .write_audit_log(
            None,
            "admin_set_device_mesh_ip",
            &node_id,
            json!({
                "mesh_ip": updated.mesh_ip,
                "swapped_node_id": swapped.as_ref().map(|d| &d.node_id),
            }),
        )
        .await;
    let mut notify_targets = vec![updated.node_id.clone()];
    if let Some(ref s) = swapped {
        notify_targets.push(s.node_id.clone());
    }
    if let Ok(devs) = state.store.admin_list_devices(Utc::now()).await {
        for d in devs {
            if d.online && d.revoked_at.is_none() {
                notify_targets.push(d.node_id);
            }
        }
    }
    notify_mesh_group_changed(&state, "", "mesh_ip_updated", &notify_targets);
    Ok(Json(json!({
        "ok": true,
        "node_id": updated.node_id,
        "mesh_ip": updated.mesh_ip,
        "swapped_node_id": swapped.as_ref().map(|d| &d.node_id),
        "swapped_mesh_ip": swapped.as_ref().and_then(|d| d.mesh_ip.as_ref()),
    })))
}

pub async fn admin_set_device_mesh_domain(
    State(state): State<AppState>,
    Path(node_id): Path<String>,
    ClientIp(client_ip): ClientIp,
    headers: HeaderMap,
    Json(body): Json<astmora_mesh::proto::SetDeviceMeshDomainRequest>,
) -> Result<Json<Value>, ApiError> {
    verify_admin_access(&state, &headers, &client_ip)?;
    let updated = state
        .store
        .set_device_mesh_domain(&node_id, body.mesh_domain.as_deref(), None, true)
        .await?;
    let _ = state
        .store
        .write_audit_log(
            None,
            "admin_set_device_mesh_domain",
            &node_id,
            json!({ "mesh_domain": updated.mesh_domain }),
        )
        .await;
    let mut notify_targets = vec![updated.node_id.clone()];
    if let Ok(devs) = state.store.admin_list_devices(Utc::now()).await {
        for d in devs {
            if d.online && d.revoked_at.is_none() {
                notify_targets.push(d.node_id);
            }
        }
    }
    notify_mesh_group_changed(&state, "", "mesh_domain_updated", &notify_targets);
    Ok(Json(json!({
        "ok": true,
        "node_id": updated.node_id,
        "mesh_domain": updated.mesh_domain,
    })))
}

pub async fn admin_get_hubnet_config(
    State(state): State<AppState>,
    ClientIp(client_ip): ClientIp,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    verify_admin_access(&state, &headers, &client_ip)?;
    let hubnet = state
        .store
        .get_hubnet_config(&state.default_hubnet)
        .await?;
    Ok(Json(json!({ "hubnet": hubnet })))
}

pub async fn admin_update_hubnet_config(
    State(state): State<AppState>,
    ClientIp(client_ip): ClientIp,
    headers: HeaderMap,
    Json(body): Json<astmora_mesh::proto::HubNetConfig>,
) -> Result<Json<Value>, ApiError> {
    verify_admin_access(&state, &headers, &client_ip)?;
    let now = Utc::now();
    let saved = state.store.save_hubnet_config(&body, now).await?;
    let _ = state
        .store
        .write_audit_log(
            None,
            "admin_update_hubnet_config",
            "hubnet_config",
            json!({
                "enabled": saved.enabled,
                "domain_suffix": saved.domain_suffix,
                "allow_self_claim_domain": saved.allow_self_claim_domain,
            }),
        )
        .await;
    let mut notify_targets = Vec::new();
    if let Ok(devs) = state.store.admin_list_devices(now).await {
        for d in devs {
            if d.online && d.revoked_at.is_none() {
                notify_targets.push(d.node_id);
            }
        }
    }
    notify_mesh_group_changed(&state, "", "hubnet_updated", &notify_targets);
    Ok(Json(json!({ "ok": true, "hubnet": saved })))
}

#[derive(Debug, Default, Deserialize)]
pub struct AdminCompactIpsBody {
    #[serde(default)]
    pub account_id: Option<String>,
}

pub async fn admin_compact_mesh_ips(
    State(state): State<AppState>,
    ClientIp(client_ip): ClientIp,
    headers: HeaderMap,
    body: Option<Json<AdminCompactIpsBody>>,
) -> Result<Json<Value>, ApiError> {
    verify_admin_access(&state, &headers, &client_ip)?;
    let account_id = body
        .and_then(|b| b.0.account_id)
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty());
    let changes = state.store.compact_mesh_ips(account_id.as_deref()).await?;
    let _ = state
        .store
        .write_audit_log(
            None,
            "admin_compact_mesh_ips",
            account_id.as_deref().unwrap_or("*"),
            json!({ "updated_count": changes.len() }),
        )
        .await;
    if !changes.is_empty() {
        let mut notify_targets: Vec<String> = changes.iter().map(|c| c.node_id.clone()).collect();
        if let Ok(devs) = state.store.admin_list_devices(Utc::now()).await {
            for d in devs {
                if d.online && d.revoked_at.is_none() {
                    notify_targets.push(d.node_id);
                }
            }
        }
        notify_mesh_group_changed(&state, "", "mesh_ip_compacted", &notify_targets);
    }
    Ok(Json(json!({
        "ok": true,
        "updated_count": changes.len(),
        "changes": changes,
    })))
}

pub async fn admin_list_relays(
    State(state): State<AppState>,
    ClientIp(client_ip): ClientIp,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    verify_admin_access(&state, &headers, &client_ip)?;
    let now = Utc::now();
    let mut relays = Vec::new();
    // Always show the Hub's built-in primary relay first.
    relays.push(AdminRelayView {
        node_id: "hub-builtin".into(),
        name: "Hub 内置主中继".into(),
        mesh_ip: None,
        relay_url: state.relay_url.clone(),
        quic_port: state.relay_quic_port,
        scope: "global".into(),
        region: "hub-primary".into(),
        updated_at: now.to_rfc3339(),
        expires_at: "permanent".into(),
        online: true,
        advertise_exit: false,
        is_builtin: true,
    });
    let edge = state.store.admin_list_relays(now).await?;
    relays.extend(edge);
    Ok(Json(json!({ "relays": relays })))
}

pub async fn admin_evict_relay(
    State(state): State<AppState>,
    Path(node_id): Path<String>,
    ClientIp(client_ip): ClientIp,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    verify_admin_access(&state, &headers, &client_ip)?;
    let peers = state.store.admin_evict_relay(&node_id).await?;
    let _ = state
        .store
        .write_audit_log(None, "admin_evict_relay", &node_id, json!({}))
        .await;
    notify_relays_changed_nodes(&state, "relay_removed", &peers);
    Ok(Json(json!({ "ok": true, "node_id": node_id, "evicted": true })))
}

pub async fn admin_rotate_mesh_group_invite(
    State(state): State<AppState>,
    Path(group_id): Path<String>,
    ClientIp(client_ip): ClientIp,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    verify_admin_access(&state, &headers, &client_ip)?;
    let now = Utc::now();
    let (invite, members) = state
        .store
        .admin_rotate_mesh_group_invite(&group_id, now)
        .await?;
    let _ = state
        .store
        .write_audit_log(
            None,
            "admin_rotate_group_invite",
            &group_id,
            json!({ "invite_id": invite.id }),
        )
        .await;
    notify_mesh_group_changed(&state, &group_id, "invite_rotated", &members);
    Ok(Json(json!({ "ok": true, "invite": invite })))
}

pub async fn admin_list_control_sessions(
    State(state): State<AppState>,
    ClientIp(client_ip): ClientIp,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    verify_admin_access(&state, &headers, &client_ip)?;
    let sessions = state.store.admin_list_control_sessions(Utc::now()).await?;
    Ok(Json(json!({ "sessions": sessions })))
}

pub async fn admin_revoke_control_session(
    State(state): State<AppState>,
    Path(session_id): Path<String>,
    ClientIp(client_ip): ClientIp,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    verify_admin_access(&state, &headers, &client_ip)?;
    let now = Utc::now();
    let (host_id, ctrl_id) = state
        .store
        .admin_revoke_control_session(&session_id, now)
        .await?;
    let _ = state
        .store
        .write_audit_log(
            None,
            "admin_revoke_control_session",
            &session_id,
            json!({ "host_node_id": host_id, "controller_node_id": ctrl_id }),
        )
        .await;
    state.web_remote.revoke_session(&session_id, "admin_revoked");
    for target in [host_id, ctrl_id] {
        state.bell_hub.notify_node(
            &target,
            HubBellEvent::ControlSessionRevoked {
                session_id: session_id.clone(),
                reason: "admin_revoked".into(),
            },
        );
    }
    Ok(Json(json!({ "ok": true, "session_id": session_id })))
}

#[derive(Debug, Deserialize)]
pub struct AuditLogQuery {
    #[serde(default)]
    pub limit: Option<usize>,
}

pub async fn admin_list_audit_logs(
    State(state): State<AppState>,
    Query(q): Query<AuditLogQuery>,
    ClientIp(client_ip): ClientIp,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    verify_admin_access(&state, &headers, &client_ip)?;
    let limit = q.limit.unwrap_or(100);
    let logs = state.store.admin_list_audit_logs(limit).await?;
    Ok(Json(json!({ "logs": logs })))
}

// ============================================================================
// Hub Admin Console Username/Password Login & Self-Service Credential Management
// ============================================================================

const ADMIN_SESSION_DOMAIN: &str = "astmora-hub-admin-session-v1";
const ADMIN_SESSION_TTL_SECS: i64 = 7 * 24 * 3600;

#[derive(Debug, serde::Serialize, serde::Deserialize)]
struct AdminSessionClaims {
    u: String,
    ep: u64,
    exp: i64,
}

fn issue_admin_session_token(state: &AppState, username: &str, token_epoch: u64) -> (String, i64) {
    use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
    let exp = Utc::now().timestamp() + ADMIN_SESSION_TTL_SECS;
    let claims = AdminSessionClaims {
        u: username.to_owned(),
        ep: token_epoch,
        exp,
    };
    let payload_bytes = serde_json::to_vec(&claims).unwrap_or_default();
    let payload_b64 = URL_SAFE_NO_PAD.encode(payload_bytes);
    let sig = astmora_mesh::proto::sign_artifact_digest(
        &state.signing_key,
        ADMIN_SESSION_DOMAIN,
        &payload_b64,
        &format!("ep:{token_epoch}"),
    );
    (format!("admsess.{payload_b64}.{sig}"), exp)
}

pub(crate) fn verify_admin_session_token(state: &AppState, token: &str) -> bool {
    use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
    let Some(rest) = token.strip_prefix("admsess.") else {
        return false;
    };
    let Some((payload_b64, sig)) = rest.split_once('.') else {
        return false;
    };
    if payload_b64.is_empty() || sig.is_empty() {
        return false;
    }
    let Ok(payload_bytes) = URL_SAFE_NO_PAD.decode(payload_b64) else {
        return false;
    };
    let Ok(claims) = serde_json::from_slice::<AdminSessionClaims>(&payload_bytes) else {
        return false;
    };
    if claims.exp <= Utc::now().timestamp() {
        return false;
    }
    let current = state
        .admin_auth
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    if claims.ep != current.token_epoch || claims.u != current.username {
        return false;
    }
    astmora_mesh::proto::verify_artifact_digest(
        &state.signing_key.public(),
        ADMIN_SESSION_DOMAIN,
        payload_b64,
        &format!("ep:{}", claims.ep),
        sig,
    )
    .is_ok()
}

fn validate_admin_username(raw: &str) -> Result<String, ApiError> {
    let trimmed = raw.trim();
    if trimmed.len() < 2 || trimmed.len() > 64 {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "管理员用户名长度须在 2～64 个字符之间",
        ));
    }
    if !trimmed
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.' | '@'))
    {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "管理员用户名仅支持字母、数字及 _ - . @",
        ));
    }
    Ok(trimmed.to_owned())
}

#[derive(Debug, Deserialize)]
pub struct AdminLoginBody {
    pub username: String,
    pub password: String,
}

pub async fn admin_auth_login(
    State(state): State<AppState>,
    ClientIp(client_ip): ClientIp,
    Json(body): Json<AdminLoginBody>,
) -> Result<Json<Value>, ApiError> {
    state
        .invite_rate_limiter
        .check_limit("hub_admin_login", &client_ip, 15)?;

    let username = body.username.trim();
    let password = body.password.clone();
    if username.is_empty() || password.is_empty() {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "请输入管理员用户名和密码",
        ));
    }
    let current = state
        .admin_auth
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    let user_matches = crate::auth::constant_time_eq_secret(username, &current.username);
    let pass_ok = crate::auth::verify_password_blocking(password, current.password_hash.clone()).await;
    if !user_matches || !pass_ok {
        state
            .invite_rate_limiter
            .record_failure("hub_admin_login", &client_ip);
        return Err(ApiError::new(
            StatusCode::UNAUTHORIZED,
            "管理员用户名或密码错误",
        ));
    }
    state
        .invite_rate_limiter
        .clear("hub_admin_login", &client_ip);
    let (token, expires_at) =
        issue_admin_session_token(&state, &current.username, current.token_epoch);
    let _ = state
        .store
        .write_audit_log(
            None,
            "admin.auth.login",
            &current.username,
            json!({ "client_ip": client_ip }),
        )
        .await;
    Ok(Json(json!({
        "ok": true,
        "token": token,
        "username": current.username,
        "is_default_password": current.is_default_password,
        "expires_at": expires_at,
    })))
}

pub async fn admin_auth_me(
    State(state): State<AppState>,
    ClientIp(client_ip): ClientIp,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    let auth_kind = crate::api::mesh_groups::verify_hub_admin_auth(&state, &headers, &client_ip)?;
    let current = state
        .admin_auth
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    let auth_mode = match auth_kind {
        crate::api::mesh_groups::AdminAuthKind::StaticKey => "admin_key",
        crate::api::mesh_groups::AdminAuthKind::SessionToken => "session",
    };
    Ok(Json(json!({
        "username": current.username,
        "is_default_password": current.is_default_password,
        "auth_mode": auth_mode,
        "updated_at": current.updated_at,
    })))
}

#[derive(Debug, Deserialize)]
pub struct UpdateAdminCredentialsBody {
    #[serde(default)]
    pub current_password: Option<String>,
    #[serde(default)]
    pub new_username: Option<String>,
    #[serde(default)]
    pub new_password: Option<String>,
}

pub async fn admin_update_credentials(
    State(state): State<AppState>,
    ClientIp(client_ip): ClientIp,
    headers: HeaderMap,
    Json(body): Json<UpdateAdminCredentialsBody>,
) -> Result<Json<Value>, ApiError> {
    let auth_kind = crate::api::mesh_groups::verify_hub_admin_auth(&state, &headers, &client_ip)?;
    let current = state
        .admin_auth
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .clone();

    // When authenticated via admin session, require current password confirmation.
    if auth_kind == crate::api::mesh_groups::AdminAuthKind::SessionToken {
        let cur_pass = body.current_password.unwrap_or_default();
        if cur_pass.is_empty() {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                "修改管理员凭据需要填写当前密码",
            ));
        }
        let ok =
            crate::auth::verify_password_blocking(cur_pass, current.password_hash.clone()).await;
        if !ok {
            return Err(ApiError::new(StatusCode::UNAUTHORIZED, "当前密码不正确"));
        }
    }

    let next_username = match body.new_username.as_deref().map(str::trim).filter(|s| !s.is_empty())
    {
        Some(u) => validate_admin_username(u)?,
        None => current.username.clone(),
    };

    let (next_hash, next_is_default) =
        match body.new_password.as_deref().filter(|s| !s.is_empty()) {
            Some(p) => {
                if p.len() < 6 || p.len() > crate::auth::MAX_PASSWORD_BYTES {
                    return Err(ApiError::new(
                        StatusCode::BAD_REQUEST,
                        "新密码长度须在 6～256 个字符之间",
                    ));
                }
                let hashed = crate::auth::hash_password_blocking(p.to_owned()).await?;
                (hashed, p == "admin123")
            }
            None => (current.password_hash.clone(), current.is_default_password),
        };

    if next_username == current.username && body.new_password.as_deref().unwrap_or("").is_empty() {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "请至少修改用户名或新密码中的一项",
        ));
    }

    let updated = crate::store::AdminCredentialsRecord {
        username: next_username.clone(),
        password_hash: next_hash,
        is_default_password: next_is_default,
        token_epoch: current.token_epoch.saturating_add(1),
        updated_at: Utc::now().to_rfc3339(),
    };
    state.store.save_admin_credentials(&updated).await?;
    {
        let mut guard = state.admin_auth.write().unwrap_or_else(|e| e.into_inner());
        *guard = updated.clone();
    }
    let _ = state
        .store
        .write_audit_log(
            None,
            "admin.auth.credentials_updated",
            &next_username,
            json!({
                "username_changed": next_username != current.username,
                "password_changed": body.new_password.as_deref().is_some_and(|s| !s.is_empty()),
            }),
        )
        .await;

    let (fresh_token, expires_at) =
        issue_admin_session_token(&state, &updated.username, updated.token_epoch);
    Ok(Json(json!({
        "ok": true,
        "username": updated.username,
        "is_default_password": updated.is_default_password,
        "token": fresh_token,
        "expires_at": expires_at,
        "updated_at": updated.updated_at,
    })))
}

pub async fn admin_auth_logout(
    State(state): State<AppState>,
    ClientIp(client_ip): ClientIp,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    let auth_kind = crate::api::mesh_groups::verify_hub_admin_auth(&state, &headers, &client_ip)?;
    if auth_kind == crate::api::mesh_groups::AdminAuthKind::SessionToken {
        let mut updated = state
            .admin_auth
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        updated.token_epoch = updated.token_epoch.saturating_add(1);
        updated.updated_at = Utc::now().to_rfc3339();
        state.store.save_admin_credentials(&updated).await?;
        {
            let mut guard = state.admin_auth.write().unwrap_or_else(|e| e.into_inner());
            *guard = updated.clone();
        }
        let _ = state
            .store
            .write_audit_log(None, "admin.auth.logout", &updated.username, json!({}))
            .await;
    }
    Ok(Json(json!({ "ok": true })))
}

#[derive(Debug, Default, Deserialize)]
pub struct AdminMarketAppsQuery {
    #[serde(default)]
    pub status: Option<String>,
}

pub async fn admin_list_market_apps(
    State(state): State<AppState>,
    ClientIp(client_ip): ClientIp,
    headers: HeaderMap,
    Query(query): Query<AdminMarketAppsQuery>,
) -> Result<Json<Value>, ApiError> {
    crate::api::mesh_groups::verify_hub_admin_auth(&state, &headers, &client_ip)?;
    let hubnet = state
        .store
        .get_hubnet_config(&state.default_hubnet)
        .await
        .unwrap_or_else(|_| state.default_hubnet.clone());
    let all = state
        .store
        .list_hub_market_apps(None, true, None, &hubnet.domain_suffix, Utc::now())
        .await?;
    let pending_count = all.iter().filter(|a| a.review_status == "pending").count();
    let approved_count = all.iter().filter(|a| a.review_status == "approved").count();
    let filter_norm = query
        .status
        .as_deref()
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty() && s != "all");
    let apps: Vec<_> = match filter_norm {
        Some(st) => all.into_iter().filter(|a| a.review_status == st).collect(),
        None => all,
    };
    Ok(Json(json!({
        "apps": apps,
        "pending_count": pending_count,
        "approved_count": approved_count,
        "hubnet": hubnet,
    })))
}

pub async fn admin_review_market_app(
    State(state): State<AppState>,
    ClientIp(client_ip): ClientIp,
    headers: HeaderMap,
    Path(app_id): Path<String>,
    Json(body): Json<astmora_mesh::proto::ReviewHubMarketAppRequest>,
) -> Result<Json<Value>, ApiError> {
    crate::api::mesh_groups::verify_hub_admin_auth(&state, &headers, &client_ip)?;
    let hubnet = state
        .store
        .get_hubnet_config(&state.default_hubnet)
        .await
        .unwrap_or_else(|_| state.default_hubnet.clone());
    let updated = state
        .store
        .review_hub_market_app(
            &app_id,
            &body.status,
            body.review_note.as_deref(),
            &hubnet.domain_suffix,
            Utc::now(),
        )
        .await?;
    let _ = state
        .store
        .write_audit_log(
            None,
            "admin.market_app.reviewed",
            &updated.id,
            json!({
                "name": updated.name,
                "owner_handle": updated.owner_handle,
                "review_status": updated.review_status,
                "review_note": updated.review_note,
            }),
        )
        .await;
    Ok(Json(json!({
        "ok": true,
        "app": updated,
    })))
}

pub async fn admin_delete_market_app(
    State(state): State<AppState>,
    ClientIp(client_ip): ClientIp,
    headers: HeaderMap,
    Path(app_id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    crate::api::mesh_groups::verify_hub_admin_auth(&state, &headers, &client_ip)?;
    state.store.delete_hub_market_app(&app_id, None).await?;
    let _ = state
        .store
        .write_audit_log(None, "admin.market_app.deleted", &app_id, json!({}))
        .await;
    Ok(Json(json!({ "ok": true, "id": app_id })))
}
