use astmora_mesh::proto::{
    CreateDomainRouteRequest, DomainRouteListResponse, DomainRouteResolveResponse,
    DomainRouteView, UpdateDomainRouteRequest,
};
use axum::{
    extract::{Path, Request, State},
    http::HeaderMap,
    Json,
};
use chrono::Utc;
use serde_json::{json, Value};

use crate::{
    auth::authenticate_device_signature,
    http::{
        client_ip_from_extensions, parse_json, path_and_query_from_req, ApiError, AppState,
        ClientIp,
    },
    api::mesh_groups::verify_hub_admin_key,
};

pub async fn list_domain_routes(
    State(state): State<AppState>,
    req: Request,
) -> Result<Json<DomainRouteListResponse>, ApiError> {
    let method = req.method().as_str().to_owned();
    let pq = path_and_query_from_req(&req);
    let headers = req.headers().clone();

    let dev = authenticate_device_signature(
        state.store.as_ref(),
        &state.replay_cache,
        &method,
        &pq,
        &headers,
        &[],
    )
    .await?;

    let routes = state
        .store
        .list_domain_routes_for_owner(&dev.account_id, &state.public_domain_base, Utc::now())
        .await?;
    Ok(Json(DomainRouteListResponse {
        public_domain_base: state.public_domain_base.clone(),
        routes,
    }))
}

pub async fn create_domain_route(
    State(state): State<AppState>,
    req: Request,
) -> Result<Json<DomainRouteView>, ApiError> {
    let method = req.method().as_str().to_owned();
    let pq = path_and_query_from_req(&req);
    let headers = req.headers().clone();
    let body_bytes = axum::body::to_bytes(req.into_body(), 64 * 1024)
        .await
        .map_err(|e| ApiError::new(axum::http::StatusCode::BAD_REQUEST, e.to_string()))?;

    let dev = authenticate_device_signature(
        state.store.as_ref(),
        &state.replay_cache,
        &method,
        &pq,
        &headers,
        &body_bytes,
    )
    .await?;
    let body: CreateDomainRouteRequest = parse_json(&body_bytes)?;
    crate::api::billing::enforce_account_quota(
        &state,
        &dev.account_id,
        crate::api::billing::QuotaKind::DomainRoutes,
    )
    .await?;
    let route = state
        .store
        .create_domain_route(
            Some(&dev.account_id),
            false,
            &body,
            &state.public_domain_base,
            Utc::now(),
        )
        .await?;
    let _ = state
        .store
        .write_audit_log(
            Some(&dev.node_id),
            "domain_route.create",
            &route.fqdn,
            json!({
                "id": route.id,
                "node_id": route.node_id,
                "target_kind": route.target_kind,
                "target_port": route.target_port,
                "enabled": route.enabled,
            }),
        )
        .await;
    Ok(Json(route))
}

pub async fn update_domain_route(
    State(state): State<AppState>,
    Path(route_id): Path<String>,
    req: Request,
) -> Result<Json<DomainRouteView>, ApiError> {
    let method = req.method().as_str().to_owned();
    let pq = path_and_query_from_req(&req);
    let headers = req.headers().clone();
    let body_bytes = axum::body::to_bytes(req.into_body(), 64 * 1024)
        .await
        .map_err(|e| ApiError::new(axum::http::StatusCode::BAD_REQUEST, e.to_string()))?;

    let dev = authenticate_device_signature(
        state.store.as_ref(),
        &state.replay_cache,
        &method,
        &pq,
        &headers,
        &body_bytes,
    )
    .await?;
    let body: UpdateDomainRouteRequest = parse_json(&body_bytes)?;
    let route = state
        .store
        .update_domain_route(
            &route_id,
            Some(&dev.account_id),
            false,
            &body,
            &state.public_domain_base,
            Utc::now(),
        )
        .await?;
    let _ = state
        .store
        .write_audit_log(
            Some(&dev.node_id),
            "domain_route.update",
            &route.fqdn,
            json!({
                "id": route.id,
                "node_id": route.node_id,
                "target_kind": route.target_kind,
                "target_port": route.target_port,
                "enabled": route.enabled,
            }),
        )
        .await;
    Ok(Json(route))
}

pub async fn delete_domain_route(
    State(state): State<AppState>,
    Path(route_id): Path<String>,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    let method = req.method().as_str().to_owned();
    let pq = path_and_query_from_req(&req);
    let headers = req.headers().clone();

    let dev = authenticate_device_signature(
        state.store.as_ref(),
        &state.replay_cache,
        &method,
        &pq,
        &headers,
        &[],
    )
    .await?;
    state
        .store
        .delete_domain_route(&route_id, Some(&dev.account_id), false)
        .await?;
    let _ = state
        .store
        .write_audit_log(
            Some(&dev.node_id),
            "domain_route.delete",
            &route_id,
            json!({}),
        )
        .await;
    Ok(Json(json!({ "ok": true })))
}

/// Edge Ingress lookup endpoint: resolves an **enabled** public domain slug.
///
/// Authorized by EITHER:
/// - A valid Hub Admin Key (`X-Astmora-Hub-Key`, bypasses peer-group scope check for global edge), OR
/// - A signed Mesh device that shares an account or Mesh Group with the target node.
pub async fn resolve_domain_route(
    State(state): State<AppState>,
    Path(slug): Path<String>,
    req: Request,
) -> Result<Json<DomainRouteResolveResponse>, ApiError> {
    let method = req.method().as_str().to_owned();
    let pq = path_and_query_from_req(&req);
    let headers = req.headers().clone();
    let client_ip = client_ip_from_extensions(req.extensions());

    let has_admin_key = verify_hub_admin_key(&state, &headers, &client_ip).is_ok();
    let caller_node_id = if has_admin_key {
        None
    } else {
        let dev = authenticate_device_signature(
            state.store.as_ref(),
            &state.replay_cache,
            &method,
            &pq,
            &headers,
            &[],
        )
        .await?;
        Some(dev.node_id)
    };

    let route = state
        .store
        .resolve_domain_route_by_slug(
            &slug,
            caller_node_id.as_deref(),
            has_admin_key,
            &state.public_domain_base,
            Utc::now(),
        )
        .await?;
    Ok(Json(DomainRouteResolveResponse {
        found: route.is_some(),
        route,
    }))
}

// ============================================================================
// Hub Admin Console Domain Routes API (`X-Astmora-Hub-Key`)
// ============================================================================

pub async fn admin_list_domain_routes(
    State(state): State<AppState>,
    ClientIp(client_ip): ClientIp,
    headers: HeaderMap,
) -> Result<Json<DomainRouteListResponse>, ApiError> {
    verify_hub_admin_key(&state, &headers, &client_ip)?;
    let routes = state
        .store
        .admin_list_domain_routes(&state.public_domain_base, Utc::now())
        .await?;
    Ok(Json(DomainRouteListResponse {
        public_domain_base: state.public_domain_base.clone(),
        routes,
    }))
}

pub async fn admin_create_domain_route(
    State(state): State<AppState>,
    ClientIp(client_ip): ClientIp,
    headers: HeaderMap,
    Json(body): Json<CreateDomainRouteRequest>,
) -> Result<Json<DomainRouteView>, ApiError> {
    verify_hub_admin_key(&state, &headers, &client_ip)?;
    let route = state
        .store
        .create_domain_route(None, true, &body, &state.public_domain_base, Utc::now())
        .await?;
    let _ = state
        .store
        .write_audit_log(
            Some("admin"),
            "admin.domain_route.create",
            &route.fqdn,
            json!({
                "id": route.id,
                "node_id": route.node_id,
                "target_kind": route.target_kind,
                "target_port": route.target_port,
                "enabled": route.enabled,
            }),
        )
        .await;
    Ok(Json(route))
}

pub async fn admin_update_domain_route(
    State(state): State<AppState>,
    ClientIp(client_ip): ClientIp,
    headers: HeaderMap,
    Path(route_id): Path<String>,
    Json(body): Json<UpdateDomainRouteRequest>,
) -> Result<Json<DomainRouteView>, ApiError> {
    verify_hub_admin_key(&state, &headers, &client_ip)?;
    let route = state
        .store
        .update_domain_route(
            &route_id,
            None,
            true,
            &body,
            &state.public_domain_base,
            Utc::now(),
        )
        .await?;
    let _ = state
        .store
        .write_audit_log(
            Some("admin"),
            "admin.domain_route.update",
            &route.fqdn,
            json!({
                "id": route.id,
                "node_id": route.node_id,
                "target_kind": route.target_kind,
                "target_port": route.target_port,
                "enabled": route.enabled,
            }),
        )
        .await;
    Ok(Json(route))
}

pub async fn admin_delete_domain_route(
    State(state): State<AppState>,
    ClientIp(client_ip): ClientIp,
    headers: HeaderMap,
    Path(route_id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    verify_hub_admin_key(&state, &headers, &client_ip)?;
    state
        .store
        .delete_domain_route(&route_id, None, true)
        .await?;
    let _ = state
        .store
        .write_audit_log(
            Some("admin"),
            "admin.domain_route.delete",
            &route_id,
            json!({}),
        )
        .await;
    Ok(Json(json!({ "ok": true })))
}
