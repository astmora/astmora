use axum::{
    extract::{Extension, Path, Query, State},
    http::{Extensions, HeaderMap, StatusCode, Uri},
    Json,
};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::{
    domain::{CredentialFilter, CredentialKind, UpsertCredentialRequest},
    plugins::PluginRegistry,
};

use super::{daemon::is_trusted_workbench_client_parts, ApiError, AppState};

#[derive(Debug, Default, Deserialize)]
pub struct ListCredentialsQuery {
    #[serde(default)]
    pub system: Option<String>,
    #[serde(default)]
    pub kind: Option<String>,
    #[serde(default)]
    pub scope: Option<String>,
    #[serde(default)]
    pub tag: Option<String>,
    #[serde(default)]
    pub q: Option<String>,
    #[serde(default = "default_true")]
    pub include_disabled: bool,
}

#[derive(Debug, Default, Deserialize)]
pub struct AuditLogsQuery {
    #[serde(default = "default_audit_limit")]
    pub limit: usize,
}

#[derive(Debug, Default, Deserialize)]
pub struct TestCredentialBody {
    #[serde(default)]
    pub method: Option<String>,
    #[serde(default)]
    pub url: Option<String>,
    #[serde(default)]
    pub timeout_sec: Option<u64>,
}

fn default_true() -> bool {
    true
}

fn default_audit_limit() -> usize {
    60
}

pub async fn list_credentials(
    State(state): State<AppState>,
    Query(query): Query<ListCredentialsQuery>,
) -> Result<Json<Value>, ApiError> {
    let kind = match query
        .kind
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty() && *s != "all")
    {
        Some(raw) => Some(CredentialKind::parse(raw)?),
        None => None,
    };
    let filter = CredentialFilter {
        system: query.system,
        kind,
        scope: query.scope,
        tag: query.tag,
        query: query.q,
        include_disabled: query.include_disabled,
    };
    let (items, summary) = state.runtime.credentials().list_views(&filter)?;
    Ok(Json(json!({
        "items": items,
        "summary": summary,
        "kinds": [
            { "id": "bearer_token", "label": "Bearer / PAT 令牌" },
            { "id": "api_key", "label": "API Key" },
            { "id": "basic_auth", "label": "账号密码 / Basic" },
            { "id": "oauth2", "label": "OAuth2 应用" },
            { "id": "database", "label": "数据库连接" },
            { "id": "ssh_key", "label": "SSH 私钥" },
            { "id": "cookie", "label": "Cookie / 会话" },
            { "id": "custom", "label": "自定义密钥组" }
        ],
    })))
}

pub async fn get_credential(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let Some(view) = state.runtime.credentials().get_view(&id)? else {
        return Err(ApiError::new(
            StatusCode::NOT_FOUND,
            format!("credential '{id}' not found"),
        ));
    };
    Ok(Json(json!({ "credential": view })))
}

pub async fn create_credential(
    State(state): State<AppState>,
    registry: Option<Extension<PluginRegistry>>,
    Json(mut body): Json<UpsertCredentialRequest>,
) -> Result<Json<Value>, ApiError> {
    if body
        .created_by
        .as_deref()
        .map(str::trim)
        .unwrap_or("")
        .is_empty()
    {
        body.created_by = Some("user".to_owned());
    }
    let view = state.runtime.credentials().upsert(body)?;
    let _ = state.runtime.credentials().record_usage(
        &view.id,
        "user",
        "web",
        "save",
        &view.system,
        true,
        &format!("saved via Web UI ({} secret fields)", view.field_keys.len()),
        false,
    );
    if let Some(Extension(reg)) = registry {
        reg.notify_local_data_changed();
    }
    Ok(Json(json!({
        "ok": true,
        "credential": view,
    })))
}

pub async fn update_credential(
    State(state): State<AppState>,
    registry: Option<Extension<PluginRegistry>>,
    Path(id): Path<String>,
    Json(mut body): Json<UpsertCredentialRequest>,
) -> Result<Json<Value>, ApiError> {
    body.id = id;
    if body
        .created_by
        .as_deref()
        .map(str::trim)
        .unwrap_or("")
        .is_empty()
    {
        body.created_by = Some("user".to_owned());
    }
    let view = state.runtime.credentials().upsert(body)?;
    let _ = state.runtime.credentials().record_usage(
        &view.id,
        "user",
        "web",
        "update",
        &view.system,
        true,
        &format!(
            "updated via Web UI ({} secret fields)",
            view.field_keys.len()
        ),
        false,
    );
    if let Some(Extension(reg)) = registry {
        reg.notify_local_data_changed();
    }
    Ok(Json(json!({
        "ok": true,
        "credential": view,
    })))
}

pub async fn delete_credential(
    State(state): State<AppState>,
    headers: HeaderMap,
    uri: Uri,
    extensions: Extensions,
    registry: Option<Extension<PluginRegistry>>,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    if !is_trusted_workbench_client_parts(&extensions, &headers, uri.query()) {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "仅允许本机、可信 Web 会话或同账号配对设备删除凭证",
        ));
    }
    let deleted = state.runtime.credentials().delete(&id)?;
    if !deleted {
        return Err(ApiError::new(
            StatusCode::NOT_FOUND,
            format!("credential '{id}' not found"),
        ));
    }
    let _ = state.runtime.credentials().record_usage(
        &id,
        "user",
        "web",
        "delete",
        &id,
        true,
        "deleted via Web UI",
        false,
    );
    if let Some(Extension(reg)) = registry {
        reg.notify_local_data_changed();
    }
    Ok(Json(json!({
        "ok": true,
        "deleted": id,
    })))
}

pub async fn reveal_credential(
    State(state): State<AppState>,
    headers: HeaderMap,
    uri: Uri,
    extensions: Extensions,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    if !is_trusted_workbench_client_parts(&extensions, &headers, uri.query()) {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "仅允许本机、可信 Web 会话或同账号配对设备查看凭证原文",
        ));
    }
    let resolved = state.runtime.credentials().resolve_unscoped(&id)?;
    let _ = state.runtime.credentials().record_usage(
        &resolved.view.id,
        "user",
        "web",
        "reveal",
        &resolved.view.system,
        true,
        "operator revealed plaintext secrets in UI",
        false,
    );
    Ok(Json(json!({
        "ok": true,
        "id": resolved.view.id,
        "secrets": resolved.secrets(),
    })))
}

pub async fn test_credential(
    State(state): State<AppState>,
    Path(id): Path<String>,
    body: Option<Json<TestCredentialBody>>,
) -> Result<Json<Value>, ApiError> {
    let req = body.map(|Json(b)| b).unwrap_or_default();
    let result = state
        .runtime
        .test_credential_http(
            &id,
            req.method.as_deref(),
            req.url.as_deref(),
            req.timeout_sec.unwrap_or(15),
        )
        .await?;
    Ok(Json(result))
}

pub async fn list_all_audit_logs(
    State(state): State<AppState>,
    Query(query): Query<AuditLogsQuery>,
) -> Result<Json<Value>, ApiError> {
    let logs = state
        .runtime
        .credentials()
        .list_audit_logs(None, query.limit)?;
    Ok(Json(json!({
        "count": logs.len(),
        "items": logs,
    })))
}

pub async fn list_credential_audit_logs(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Query(query): Query<AuditLogsQuery>,
) -> Result<Json<Value>, ApiError> {
    let logs = state
        .runtime
        .credentials()
        .list_audit_logs(Some(&id), query.limit)?;
    Ok(Json(json!({
        "credential_id": id,
        "count": logs.len(),
        "items": logs,
    })))
}

#[derive(Debug, Default, Deserialize)]
pub struct ListCredentialRequestsQuery {
    #[serde(default)]
    pub agent: Option<String>,
    #[serde(default)]
    pub session: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
pub struct CancelCredentialRequestBody {
    #[serde(default)]
    pub reason: Option<String>,
}

pub async fn list_credential_requests(
    State(state): State<AppState>,
    Query(query): Query<ListCredentialRequestsQuery>,
) -> Json<Value> {
    let items: Vec<_> = state
        .runtime
        .list_pending_credential_requests()
        .into_iter()
        .filter(|req| {
            query
                .agent
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .is_none_or(|a| req.agent_id == a)
        })
        .filter(|req| {
            query
                .session
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .is_none_or(|s| req.session_id == s)
        })
        .collect();
    let pending_count = items.len();
    Json(json!({
        "items": items,
        "pending_count": pending_count,
    }))
}

pub async fn submit_credential_request(
    State(state): State<AppState>,
    Path(request_id): Path<String>,
    Json(body): Json<Value>,
) -> Result<Json<Value>, ApiError> {
    let use_existing = body
        .get("use_existing_id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let payload: Option<UpsertCredentialRequest> = if use_existing.is_some() {
        None
    } else if let Some(nested) = body.get("credential").filter(|v| !v.is_null()) {
        Some(serde_json::from_value(nested.clone()).map_err(|e| {
            ApiError::new(
                StatusCode::BAD_REQUEST,
                format!("invalid credential payload: {e}"),
            )
        })?)
    } else {
        Some(serde_json::from_value(body.clone()).map_err(|e| {
            ApiError::new(
                StatusCode::BAD_REQUEST,
                format!("invalid credential payload: {e}"),
            )
        })?)
    };
    let (resolved_req, view) =
        state
            .runtime
            .submit_credential_request(&request_id, use_existing, payload)?;
    Ok(Json(json!({
        "ok": true,
        "request_id": resolved_req.id,
        "credential": view,
    })))
}

pub async fn cancel_credential_request(
    State(state): State<AppState>,
    Path(request_id): Path<String>,
    body: Option<Json<CancelCredentialRequestBody>>,
) -> Result<Json<Value>, ApiError> {
    let reason = body.and_then(|Json(b)| b.reason);
    let resolved_req = state
        .runtime
        .cancel_credential_request(&request_id, reason)?;
    Ok(Json(json!({
        "ok": true,
        "request_id": resolved_req.id,
        "cancelled": true,
    })))
}
