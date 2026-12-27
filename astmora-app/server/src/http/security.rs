use axum::{
    extract::{Path, Query, State},
    http::{Extensions, HeaderMap, StatusCode, Uri},
    Json,
};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::runtime::{ApprovalDecision, PermissionMode, SecurityPolicy};

use super::{daemon::is_trusted_workbench_client_parts, ApiError, AppState};

#[derive(Debug, Default, Deserialize)]
pub struct ListApprovalsQuery {
    #[serde(default)]
    pub agent: Option<String>,
    #[serde(default)]
    pub session: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
pub struct ListReviewsQuery {
    #[serde(default)]
    pub agent: Option<String>,
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default)]
    pub limit: Option<usize>,
}

#[derive(Debug, Deserialize)]
pub struct UpdateSecurityPolicyBody {
    #[serde(default)]
    pub mode: Option<String>,
    #[serde(default)]
    pub allow_interactive_approvals: Option<bool>,
    #[serde(default)]
    pub enable_os_sandbox: Option<bool>,
    #[serde(default)]
    pub extra_writable_roots: Option<Vec<String>>,
    #[serde(default)]
    pub allow_approval_keys: Option<Vec<String>>,
    #[serde(default)]
    pub deny_rules: Option<Vec<String>>,
}

#[derive(Debug, Deserialize)]
pub struct ResolveApprovalBody {
    pub decision: String,
    #[serde(default)]
    pub reason: Option<String>,
}

fn security_policy_payload(state: &AppState, policy: &SecurityPolicy) -> Value {
    json!({
        "policy": policy,
        "sandbox": state.runtime.sandbox_status(),
        "project_policy_path": state.runtime.project_policy_path(),
        "loaded_files": state.runtime.policy_loaded_files(),
        "hooks": state.runtime.project_hooks(),
    })
}

pub async fn get_security_policy(State(state): State<AppState>) -> Json<Value> {
    let policy = state.runtime.security_policy();
    Json(security_policy_payload(&state, &policy))
}

pub async fn reload_security_policy(
    State(state): State<AppState>,
    headers: HeaderMap,
    uri: Uri,
    extensions: Extensions,
) -> Result<Json<Value>, ApiError> {
    if !is_trusted_workbench_client_parts(&extensions, &headers, uri.query()) {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "仅允许本机、可信 Web 会话或同账号配对设备重载安全策略",
        ));
    }
    let loaded = state.runtime.reload_project_policy();
    let _ = state.config.save_security_policy(&loaded.policy);
    Ok(Json(json!({
        "policy": loaded.policy,
        "sandbox": state.runtime.sandbox_status(),
        "project_policy_path": loaded.project_policy_path,
        "loaded_files": loaded.loaded_files,
        "hooks": loaded.hooks,
        "warnings": loaded.warnings,
    })))
}

pub async fn update_security_policy(
    State(state): State<AppState>,
    headers: HeaderMap,
    uri: Uri,
    extensions: Extensions,
    Json(body): Json<UpdateSecurityPolicyBody>,
) -> Result<Json<Value>, ApiError> {
    if !is_trusted_workbench_client_parts(&extensions, &headers, uri.query()) {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "仅允许本机、可信 Web 会话或同账号配对设备修改安全策略",
        ));
    }
    let mut policy = state.runtime.security_policy();
    if let Some(raw_mode) = body.mode.as_deref() {
        let mode = raw_mode
            .parse::<PermissionMode>()
            .map_err(|err| ApiError::new(StatusCode::BAD_REQUEST, err))?;
        if mode == PermissionMode::DangerFullAccess {
            let keep_interactive = policy.allow_interactive_approvals;
            let keep_allows = policy.allow_approval_keys.clone();
            let keep_denies = policy.deny_rules.clone();
            let keep_roots = policy.extra_writable_roots.clone();
            policy = SecurityPolicy::danger_full_access();
            policy.allow_interactive_approvals = keep_interactive;
            policy.allow_approval_keys = keep_allows;
            policy.deny_rules = keep_denies;
            policy.extra_writable_roots = keep_roots;
        } else {
            policy.mode = mode;
            policy.protect_runtime_data = true;
            policy.protect_sensitive_paths = true;
            policy.enable_os_sandbox = true;
        }
    }
    if let Some(interactive) = body.allow_interactive_approvals {
        policy.allow_interactive_approvals = interactive;
    }
    if let Some(sandbox) = body.enable_os_sandbox {
        policy.enable_os_sandbox = sandbox;
    }
    if let Some(roots) = body.extra_writable_roots {
        policy.extra_writable_roots = roots
            .into_iter()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
            .map(std::path::PathBuf::from)
            .collect();
    }
    if let Some(keys) = body.allow_approval_keys {
        policy.allow_approval_keys = keys
            .into_iter()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
            .collect();
    }
    if let Some(rules) = body.deny_rules {
        policy.deny_rules = rules
            .into_iter()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
            .collect();
    }
    state.runtime.set_security_policy(policy.clone());
    state.config.save_security_policy(&policy)?;
    Ok(Json(security_policy_payload(&state, &policy)))
}

pub async fn list_approvals(
    State(state): State<AppState>,
    Query(query): Query<ListApprovalsQuery>,
) -> Json<Value> {
    let items: Vec<Value> = state
        .runtime
        .list_pending_approvals()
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
        .filter_map(|req| {
            let mut val = serde_json::to_value(&req).ok()?;
            if let Some((gk_state, hub_summary, hub_rec)) =
                state.bus.approval_gatekeeper_meta(&req.id)
            {
                if let Some(obj) = val.as_object_mut() {
                    obj.insert("gatekeeper_state".to_owned(), Value::String(gk_state));
                    if let Some(sum) = hub_summary {
                        obj.insert("hub_summary".to_owned(), Value::String(sum));
                    }
                    if let Some(rec) = hub_rec {
                        obj.insert("hub_recommendation".to_owned(), Value::String(rec));
                    }
                }
            }
            Some(val)
        })
        .collect();
    let pending_count = items.len();
    Json(json!({
        "items": items,
        "pending_count": pending_count,
    }))
}

pub async fn resolve_approval(
    State(state): State<AppState>,
    headers: HeaderMap,
    uri: Uri,
    extensions: Extensions,
    Path(id): Path<String>,
    Json(body): Json<ResolveApprovalBody>,
) -> Result<Json<Value>, ApiError> {
    if !is_trusted_workbench_client_parts(&extensions, &headers, uri.query()) {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "仅允许本机、可信 Web 会话或同账号配对设备处理安全审批",
        ));
    }
    let reason = body
        .reason
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty());
    let decision = match body.decision.trim().to_ascii_lowercase().as_str() {
        "allow_once" | "once" | "allow" => ApprovalDecision::AllowOnce,
        "allow_session" | "session" => ApprovalDecision::AllowSession,
        "allow_project" | "project" | "always" => ApprovalDecision::AllowProject,
        "downgrade" => ApprovalDecision::Downgrade { reason },
        "deny" | "reject" => ApprovalDecision::Deny { reason },
        other => {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                format!("invalid approval decision `{other}` (expected `allow_once`, `allow_session`, `allow_project`, `downgrade`, or `deny`)"),
            ));
        }
    };
    let delivered = state
        .runtime
        .resolve_approval_checked(&id, decision)
        .map_err(|err| ApiError::new(StatusCode::BAD_REQUEST, err))?;
    if !delivered {
        return Err(ApiError::new(
            StatusCode::NOT_FOUND,
            format!("pending approval `{id}` not found or already resolved"),
        ));
    }
    Ok(Json(json!({
        "ok": true,
        "approval_id": id,
        "delivered": true,
    })))
}

pub async fn list_reviews(
    State(state): State<AppState>,
    Query(query): Query<ListReviewsQuery>,
) -> Result<Json<Value>, ApiError> {
    let limit = query.limit.unwrap_or(50).clamp(1, 200);
    let items = state
        .runtime
        .list_review_tickets(query.agent.as_deref(), query.status.as_deref(), limit)
        .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    let count = items.len();
    Ok(Json(json!({
        "ok": true,
        "items": items,
        "count": count,
    })))
}

pub async fn get_review(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let item = state
        .runtime
        .get_review_ticket(&id)
        .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
        .ok_or_else(|| {
            ApiError::new(
                StatusCode::NOT_FOUND,
                format!("review ticket `{id}` not found"),
            )
        })?;
    Ok(Json(json!({
        "ok": true,
        "ticket": item,
    })))
}
